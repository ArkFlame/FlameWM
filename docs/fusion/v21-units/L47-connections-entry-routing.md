V21-DONE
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
- `scripts/version` was read but not run because it invokes prohibited Python.
  Git state was not inspected because the brief forbids Git commands.
- `.vendor/**`: searched for `plasma-nm` and `bluedevil`; neither reference was
  present. No upstream code copied or external reference fetched.
- Entry-routing source scan confirmed the live tree already has tab-aware OPEN
  wire compatibility, shared Network popup lease, retained `tray-bluetooth`
  anchor, shared dismissal group, authoritative Bluetooth visibility, and both
  panel template buttons. Those changes were present before this unit's edit.
- Scan -> land cycle 1: read the network key route and the tab model; found
  arrow navigation only switched Wi-Fi -> Bluetooth on Right and
  Bluetooth -> Wi-Fi on Left, so reverse-direction wrapping was missing.
  Updated `helper_events` so Left/Right both cycle between the two tabs while
  retaining existing text-field focus exclusions and reprojection behavior.
- Scan -> land cycle 2: traced tab projection and popup stylesheet. Both tab
  content panes have the same fixed 350px height and the popup itself has fixed
  height, so content geometry remains stable. No additional source defect was
  confirmed; no speculative change made.
- Current source status projection uses only `SystemSnapshot.bluetooth.available`
  for visibility and its `powered` field for state.
- Source-only verification: no formatter, build, check, test, or runtime command
  was run, as required.
- Next-worst problems: Bluetooth pane currently provides only fixed device rows
  and lacks richer discovery/pairing workflows; assess against the dedicated
  Bluetooth subsystem units before changing this routing slice.
- Future acceptance observations: legacy OPEN defaults to Wi-Fi; explicit
  network/Bluetooth origins select the corresponding tab; generic opens retain
  the last selection; all entry points share one popup lease and dismissal
  group; unavailable Bluetooth is hidden; Left/Right wrap between tabs;
  switching tabs preserves the popup's content geometry.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` — wrap
    Left/Right tab navigation in either direction.
  - `docs/fusion/v21-units/L47-connections-entry-routing.md` — record current
    source evidence, cycles, limitations, and future acceptance observations.
- Blockers: no source blocker; verification is prohibited by the task brief.
