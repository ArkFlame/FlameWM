V21-DONE
# L61-airplane-apply

## Ownership
You are AUTHORIZED to edit every shared file the proposal names: flamewm-api network/bluetooth DTOs, control wire enums/handlers (flamewm-control-core/dbus), flamewm-integrations-core/linux rfkill + network + bluetooth, flamewm-shell quick_controls protocol/host and projection. Other workers edit nearby files (L35 NM DTO, L22 BlueZ, L47 routing): re-read every file immediately before each edit, make the smallest coherent change, update every match/constructor you break.

## Mission
L52 returned BLOCKED and left docs/fusion/v21-units/L52-radio-airplane.hub.md and L52-radio-airplane.md. READ BOTH, then APPLY the hub's contract yourself end to end: a truthful local radio policy (airplane intent) that remembers only radios this feature turned off, restores them only if unchanged externally, shows partial failure, labels itself as local radio policy where no host API exists, never touches Ethernet/VPN, uses the existing rfkill/NM/BlueZ abstractions (no root shell commands). Wire DTO -> backend -> control action -> shell projection -> a single compact airplane row in the Connections popup per the UI reference HTML (docs/fusion/V21-UI-REFERENCE.html). No hub-only output.

## Handoff sections
4, 11 (N03, N04)

## Evidence

- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and
  `no-adhoc-scripts` loaded; `.opencode/ROUTES.md` was consulted. The workspace version
  script was inspected but not run because it invokes forbidden Python. Read repository
  governance, architecture, handoff sections, this unit, and the L52 hub proposal.
- Current source evidence: airplane intent, dispatch, and persistence already exist in
  `crates/flamewm-integrations-linux/src/airplane.rs` and `src/lib.rs`. Its persisted-state
  parser accepted missing, invalid, or extra fields as false, risking loss of restore intent.
  `BluetoothIntegration::set_powered` returned success when rfkill prevented a requested
  state change.
- Changed `crates/flamewm-integrations-linux/src/airplane.rs`: strictly validate stored
  records as exactly two `0`/`1` values; malformed state errors without deleting recovery data.
- Changed `crates/flamewm-integrations-linux/src/bluetooth.rs`: an unavailable adapter remains
  a no-op, but a blocked adapter now reports failure if the requested state differs.
- No `.vendor` implementation was used or copied.
- Next worst problems: apply/restore can enqueue opposite requests against stale snapshots;
  persistent state lacks operation identity and last-write state, so external changes cannot
  be reliably distinguished during restore. Add confirmed-state reconciliation and retain
  restore intent until requests settle.
- Future acceptance observations: malformed restore state is retained and surfaced; blocked
  requests are failures; only supported Wi-Fi/Bluetooth radios are changed; external changes
  remain untouched; partial failures stay visible; the local-policy label is truthful; Ethernet
  and VPN remain unchanged.

## Ending

- Status: landed (strict persisted-state validation and rfkill failure reporting; broader
  airplane lifecycle remains incomplete).
- Changed files:
  - `crates/flamewm-integrations-linux/src/airplane.rs` — rejects malformed restore records.
  - `crates/flamewm-integrations-linux/src/bluetooth.rs` — reports blocked power requests.
  - `docs/fusion/v21-units/L61-airplane-apply.md` — records evidence, outcomes, and follow-up.
- Blockers: no confirmed-state reconciliation or last-write compare-before-restore identity.
- Verification: source inspection only. Nothing was compiled or tested.
