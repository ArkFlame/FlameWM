V21-OPEN
# L22-bluez-model-r2

## Ownership
flamewm-integrations-linux bluetooth/BlueZ modules, pairing agent, flamewm-api bluetooth DTOs, shell projection/bluetooth.rs and quick_controls bluez host. Read L03-bluez-pairing.md first.

## Mission
Adapter-qualified device identity, single section per device, Powered/Discovering confirmation, discovery lifetime scoped to the visible tab, complete pair state machine on the existing sender-pinned agent, trust/disconnect/forget with consent, lock cancellation, service restart handling. Expose DTOs and wire them to the shell.

## Handoff sections
4, 11 (B01-B06)

## Evidence

- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`,
  `no-adhoc-scripts`.
- Source traced: `crates/flamewm-integrations-linux/src/bluetooth.rs` confines
  devices to the default adapter path and emits that path in each device DTO.
  State tracks `Powered` and paired/trusted/connected, but not `Discovering`;
  `DeviceOp` covers Pair, Trusted, and Remove, with no observed disconnect or
  discovery action. `bluetooth_agent.rs` has a queued deferred-prompt agent.
  Caller, lock, restart, and tab-lifetime behavior remain unconfirmed.
- Reference: `.vendor/vela-main/bluetooth/src/agent.c` is cited in active source
  for RegisterAgent/RequestDefaultAgent and unregister-on-teardown precedent.
  Exact revision and license were not established.

## Closeout

- Status: blocked; no useful production code landed. Keep `V21-OPEN`.
- Files changed: this unit report only, documenting source evidence and bounded findings.
- Blockers: the source-only constraint and incomplete end-to-end ownership trace
  did not establish a safe production repair; no tests may be authored or run.
- Next worst problems: confirm supported multi-adapter identity and `Discovering`
  authority, then trace pairing cancellation on lock/service loss and UI discovery
  lifetime before changing those flows.
- Future acceptance observations: confirm PIN/passkey entry and display,
  confirmation, authorization, reject/cancel/timeout, lock and service-loss
  cancellation, adapter hotplug/restart, one row per adapter/device, and truthful
  Powered/Discovering state. These are observations, not tests or claims.
- Checks: none; nothing compiled or tested.
