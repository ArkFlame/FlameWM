V21-OPEN
# L12-network-bt-tray-entry

## Ownership
Tray/status entry points and routing for Connections: crates/flamewm-shell taskbar/status network + bluetooth entries, quick_controls routing, hotkey/menu links. Coordinate with L01 (UI) via its unit file; do not edit its popup component files.

## Mission
U05: network icon opens Connections on Wi-Fi tab, Bluetooth icon on Bluetooth tab, same surface, previous-tab memory for generic opens, existing shortcuts/menu links preserved, closing cancels UI-only waits, no second manager, no duplicate subscriptions. Also tray icon states derive from real backend state only.

## Handoff sections
4, 11 (U05)

## Evidence

- Current implementation: `app/popups.rs` only maps the `"network"` open
  request to `QuickControlKind::Network` and anchors it to `tray-network`.
- `quick_controls/protocol.rs` carries no initial tab; the helper host,
  popup-role mapping, and dismiss routing are exhaustive over kinds that do not
  include Bluetooth.
- No Bluetooth status projection module exists under
  `crates/flamewm-shell/src/taskbar/status/`; helper's network projection
  exposes a Bluetooth row but this is not a tray entry.
- No `.vendor/**` checkout was found; no external reference was used.
- Cross-owner coordination needed for the shared Connections surface is
  detailed in `L12-network-bt-tray-entry.hub.md`.

## Status: partial

### Files changed

- `docs/fusion/v21-units/L12-network-bt-tray-entry.hub.md` — records the exact
  shared API/routing contract needed to wire both entry points without an
  independent popup or duplicate state owner.
- `docs/fusion/v21-units/L12-network-bt-tray-entry.md` — records source
  evidence, blocker, and future acceptance observations.

### Blockers

- The assigned tray-entry path depends on the L01-owned Connections popup and
  shared quick-control protocol/host routing. No L01 unit file or frozen shared
  interface was available in the workspace, and changing those shared hubs
  independently would violate the ownership contract.
- Existing status projection has no Bluetooth tray entry. A truthful entry
  requires coordinated wiring to authoritative backend state, not a decorative
  icon or the network helper's Bluetooth row.

### Next worst source-confirmed problems

- After L01 defines the shared Connections open/tab interface, wire network and
  Bluetooth tray actions and retained anchors to it while preserving the
  `network.open` route and dismissal group.
- Add Bluetooth tray visibility/state projection only after confirming the
  canonical authoritative Bluetooth snapshot contract and its existing callers.

### Future acceptance observations (not tests)

- Opening from the network tray shows the shared Connections surface on Wi-Fi;
  opening from Bluetooth shows that same surface on Bluetooth.
- A generic reopen retains the last selected tab; explicit tray routes override
  it, while existing network shortcuts and menus continue to work.
- One shared surface/lease and one backend event owner remain in use; closing
  cancels only UI-transient work and does not stop persistent connections.
- Bluetooth tray presence and state follow actual backend availability and
  powered/blocked state; unknown or unavailable state is not represented as
  success.
- Both entry anchors resolve to the correct current taskbar geometry after
  panel/output changes.
