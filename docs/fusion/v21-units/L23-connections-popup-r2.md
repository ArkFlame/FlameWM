V21-OPEN
# L23-connections-popup-r2

## Ownership
Shell quick-controls popup UI + shared components (flamewm-shell quick_controls/**, projection/**, ui templates) consuming L21/L22 DTOs as they land (re-read their files; they edit concurrently). Read L01 and L12 unit files.

## Mission
Land the shared compact components (header, tabs, icon button, switch row, range row, list row, section label, inline status, scroll viewport) per the reference HTML and the unified Connections popup with Wi-Fi|Bluetooth tabs, search, refresh, radio switches, airplane row, connected-first lists, keyboard navigation, accessible names/tooltips. Wire real actions only.

## Handoff sections
3, 4, 5, 11 (U01-U07)

## Evidence

- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12,
  `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, this unit,
  and the L01/L12/L02/L03 unit contracts. Loaded
  `flamewm-source-first`, `flamewm-semantic-modularization`,
  `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and
  `no-adhoc-scripts`.
- Version script inspection: `scripts/version` invokes prohibited
  `python3`; it was not run.
- Current source reviewed: `crates/flamewm-shell/src/quick_controls/{popup.rs,
  protocol.rs}`, `crates/flamewm-shell/src/projection/network.rs`,
  `crates/flamewm-api/src/system.rs`, and `ui/shell/network.html`.
- The existing Wi-Fi popup and projection have live scan, toggle, filter,
  connect, disconnect, secret-prompt and row actions. The template is a
  standalone `wifi-popup`; Bluetooth is only an informational status row.
  `SystemSnapshot` does expose broad Bluetooth adapter availability/power and
  device records, but lacks the adapter-to-device, discovery and per-operation
  result details required for truthful quick-control actions.
  Building a replacement in this unit without the parent-owned shared OPEN
  kind/surface routing or L02/L03 adapter-aware DTO/action contracts would
  require duplicate routing or speculative/fake controls.
- `.vendor/**` search found no files; no external reference was fetched or
  copied. No production code was changed because the missing
  protocol, registry and backend contracts are outside this unit's ownership.

## Status

partial

## Files changed

- `docs/fusion/v21-units/L23-connections-popup-r2.hub.md` — exact shared
  protocol/routing and backend-contract requests required to implement the
  unified surface safely.
- `docs/fusion/v21-units/L23-connections-popup-r2.md` — source evidence,
  blockers, and future acceptance observations.

## Blockers

- Parent-owned shared OPEN protocol, popup role/registry and surface routing
  must provide a unified Connections open intent with explicit-origin tab
  selection and generic last-tab retention.
- L02/L03 must publish adapter-aware snapshots and truthful typed action/
  acknowledgement contracts before UI controls can be wired.
- The full shared compact component set and unified Wi-Fi/Bluetooth popup are
  not landed. No production implementation is safe within the available UI
  contract.
- Source-only restrictions prohibit builds, checks and tests; nothing was
  compiled or tested.

## Next worst problems found

- Bluetooth remains a passive status row in the live Wi-Fi popup; no
  Connections-specific adapter/device management surface exists in the
  reviewed quick-control path.
- The current network template uses a standalone Wi-Fi popup and its own
  hard-coded component styles, rather than the unified shared component
  grammar.
- The current broad system snapshots do not provide enough per-adapter
  operation state for truthful radio, airplane, scan/discovery, and device
  actions.

## Future acceptance observations (not tests)

- Both tray origins use one Connections surface; network explicitly selects
  Wi-Fi, Bluetooth explicitly selects Bluetooth, and generic reopen retains
  the last tab.
- Wi-Fi connected/available rows, search, scan, secrets and action results
  retain existing behavior; device identity remains stable across updates.
- Bluetooth lists actual adapter/device state without duplicate rows; pending,
  failure, pairing consent, stale completion and service-loss states remain
  truthful and do not expose secrets.
- Shared compact controls provide meaningful names/tooltips, keyboard
  navigation/focus, and consistent pending/disabled states, with bounded
  content on small screens.
