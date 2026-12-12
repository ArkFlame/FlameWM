V21-OPEN
# L61-airplane-apply

## Ownership
You are AUTHORIZED to edit every shared file the proposal names: flamewm-api network/bluetooth DTOs, control wire enums/handlers (flamewm-control-core/dbus), flamewm-integrations-core/linux rfkill + network + bluetooth, flamewm-shell quick_controls protocol/host and projection. Other workers edit nearby files (L35 NM DTO, L22 BlueZ, L47 routing): re-read every file immediately before each edit, make the smallest coherent change, update every match/constructor you break.

## Mission
L52 returned BLOCKED and left docs/fusion/v21-units/L52-radio-airplane.hub.md and L52-radio-airplane.md. READ BOTH, then APPLY the hub's contract yourself end to end: a truthful local radio policy (airplane intent) that remembers only radios this feature turned off, restores them only if unchanged externally, shows partial failure, labels itself as local radio policy where no host API exists, never touches Ethernet/VPN, uses the existing rfkill/NM/BlueZ abstractions (no root shell commands). Wire DTO -> backend -> control action -> shell projection -> a single compact airplane row in the Connections popup per the UI reference HTML (docs/fusion/V21-UI-REFERENCE.html). No hub-only output.

## Handoff sections
4, 11 (N03, N04)

## Evidence

- Source evidence from the assigned inspection: `crates/flamewm-api/src/system.rs` has
  `NetworkSnapshot::{wifi_enabled,wifi_hardware_enabled,wifi_pending}`, `BluetoothSnapshot`
  with observed availability/power, and `SystemAction::SetWifiEnabled`, but no airplane
  snapshot/action or Bluetooth adapter-power action. A repository scan found no
  `airplane` or `SetBluetoothPowered` implementation in `crates`.
- `docs/fusion/v21-units/L52-radio-airplane.hub.md` specifies the cross-owner contract:
  typed intent and operation view, adapter-owned requests/observations, per-radio outcome,
  compare-before-restore, and one local-policy row. L52's unit records that canonical API,
  integration, and shell wiring is absent.
- Outcome: BLOCKED; no useful production slice landed. The behavior requires coordinated
  shared API, control-wire, NM/BlueZ integration, and shell changes. The hub explicitly
  assigns adjacent DTO work to L35 and L22; changing those shared interfaces without
  coordinating their owners risks incompatible or orphaned wiring. No standalone slice
  was identified that could provide the requested truthful behavior.
- Blockers: canonical airplane intent/restore state and partial-result representation are
  absent; BlueZ adapter power has no typed action; existing Wi-Fi-only action cannot
  coordinate both radios. No source files were changed.
- Next worst problems: add coordinated DTO/action contracts and stable operation identity;
  then connect NM/BlueZ requests and confirmed state to compare-before-restore coordination,
  control encoding/decoding, and shell projection/UI.
- Future acceptance observations: only supported Wi-Fi/Bluetooth radios are considered;
  only radios actually changed by this feature are remembered; restoration occurs only
  when observed state still matches the feature's last write; external changes are preserved;
  unavailable radios are not treated as disabled; failures remain distinct and partial
  success visible without optimistic state; UI identifies this as local radio policy;
  Ethernet and VPN remain untouched.

## Ending

- Status: BLOCKED (no useful production code landed).
- Changed files: `docs/fusion/v21-units/L61-airplane-apply.md` — records source evidence,
  outcome, blockers, next work, and future acceptance observations.
- Verification: documentation edit only; no build, tests, formatter, or runtime checks.
