V21-OPEN
# L116-bt-device-list

## Ownership
May edit crates/flamewm-shell/src/projection/network.rs, ui/shell/network.html, integrations-linux/src/bluetooth.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Bluetooth tab device rows: Paired section then Available, per-row connect/disconnect/forget actions, battery percent if BlueZ reports it, stable ordering by name then address, connected first.

## Evidence
Workspace version is 0.2.48; `Cargo.toml:5-8` confirms Rust 2024 and MSRV 1.89.
The assigned live files differ from the paths in the original ownership text:
`crates/flamewm-shell/src/projection/network.rs`,
`ui/shell/network.html`, and
`crates/flamewm-integrations-linux/src/bluetooth.rs` (crate directory is
`flamewm-integrations-linux`). `network.rs:1027-1048` projects only one
summary/trust row, while `network.html:73` has only one Bluetooth row.
`bluetooth.rs:273-290,541-561` parses and projects paired/trusted/connected
states, but not Battery1. `crates/flamewm-api/src/system.rs:406-425` has no
battery field; `BluetoothDeviceOp` and its wire/backend consumers currently
lack connect/disconnect (`crates/flamewm-api/src/system.rs:285-301`,
`crates/flamewm-control-wire/src/action.rs:191-194,351-354`,
`crates/flamewm-integrations-linux/src/bluetooth.rs:186-209`). Those shared
changes are required for the assigned device-list mission and are recorded in
`L116-bt-device-list.hub.md`.

Route evidence: loaded `flamewm-source-first`, `no-adhoc-scripts`, and
`lean-code`; source-first route required, no applicable external APIs queried.
Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12,
`docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
`.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md`.
The prescribed `scripts/version` execution was not run because it invokes
forbidden Python; version was read from `Cargo.toml`. No relevant Bluetooth
implementation was identified in the sampled `.vendor` source search;
upstream precedent/revision/license is unresolved. Architecture exceptions
file was too large to read within the read-only tool's one-read limit; no new
crate edge or product source was added.

## Status
partial

## Files changed
- `docs/fusion/v21-units/L116-bt-device-list.hub.md` — records exact shared
  API, wire, backend and repeated-row contracts needed to complete the mission.
- `docs/fusion/v21-units/L116-bt-device-list.md` — records live-source findings,
  route evidence, blockers and future acceptance observations.

## Blockers
The current model, operation enum/wire dispatch, and template cannot express
per-device connect/disconnect or battery values or repeated device rows. The
shared hub changes are parent-owned and must land before the mission can be
implemented without orphan controls or fabricated state. No production code
was changed; `V21-OPEN` remains.

## Next worst problems found
1. Once shared changes land, implement stable identity-keyed rows with
   connected devices first, then paired and available without duplicate
   devices; connect/disconnect/forget must target the exact adapter/device.
2. Project Battery1 percentage only when BlueZ supplies valid data.

## Future acceptance observations (not tests)
Observe multiple adapters and mutable names; connected/paired/available
transitions without duplicate rows; deterministic name-then-address ordering
with connected devices first; actual battery present/absent/out-of-range
behavior; exact-device connect/disconnect and confirmed forget; adapter
removal, BlueZ restart, and no stale row actions.
