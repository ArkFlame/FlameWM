# L52 shared-hub proposal — local airplane radio policy

Status: proposal only; parent applies shared-owner changes. Preserve L52 `BLOCKED` until the
canonical owners are changed and verified in an authorized phase.

## Required shared files and owners

- `crates/flamewm-api/src/system.rs` — `flamewm-api` owns the typed snapshot and actions.
- `crates/flamewm-integrations-linux/src/bluetooth.rs` and Bluetooth action dispatch — Linux
  integration owns BlueZ adapter power requests and observed adapter state.
- `crates/flamewm-integrations-linux/src/network_manager/{mod.rs,actions.rs,reply.rs}` plus
  `network_slot.rs` dispatch as applicable — NetworkManager integration owns Wi-Fi requests,
  observed state and acknowledgements. Add an rfkill-backed radio observation only through the
  existing integration owner if NM's hardware-enabled property is insufficient; do not create a
  second independent state authority.
- `crates/flamewm-shell/src/quick_controls/host/network.rs` (or current canonical host file) and
  `crates/flamewm-shell/src/projection/network.rs` — shell host routes the action and projection
  derives display state from `SystemSnapshot`.
- The current quick-controls HTML/template and its generated control protocol/action decoder —
  shell UI owns the row; use the repository's existing action encoding and snapshot serialization,
  with no parallel airplane state store.

## Minimal API contract

Add a typed airplane operation to `SystemAction`, distinct from `SetWifiEnabled` and
`BluetoothDevice`, and include explicit `SetBluetoothPowered(bool)` for the adapter-level request.
The airplane action means “apply local policy disabled/enabled”; it does not claim host-wide
airplane mode. Reject stale snapshot generations using the existing generation contract.

Extend `SystemSnapshot` with an airplane operation view containing:

- operation phase: idle, applying, restoring, or partially failed;
- requested airplane intent, when an operation is pending or settled;
- per supported radio (Wi-Fi, Bluetooth): supported/available, observed enabled/powered,
  pending target, and last operation result (`unchanged`, `changed`, or secret-free error text).

Only Wi-Fi and Bluetooth are eligible. Do not include Ethernet, VPN, or networking-wide enablement.
Unknown/unavailable radios are not reported as disabled and are never acted upon.

The operation must carry a stable request/generation identity so late acknowledgements cannot
overwrite a newer request. Report partial failure per radio and keep observed native state
authoritative; never optimistically mark a radio changed. A failure to request or confirm one radio
must not hide the other radio's result.

## State and restore semantics

The coordinator records a radio's prior observed state only when this airplane operation actually
changes that supported radio. On airplane-off, restore a recorded state only if the current
observed value still equals the value last written by this feature. If hardware/software state
changed externally, discard that restore entry and leave the external state alone. Do not restore
radios the feature did not change. Clear entries on service-generation change or adapter identity
change rather than applying stale intent to a replacement device.

NM and BlueZ adapters remain the sole request/observation owners for their respective radios.
Airplane coordination issues normal typed actions and consumes their confirmed snapshots/results;
it must not write global rfkill state or bypass either backend. Hardware block, missing service,
unsupported radio, timeout/rejection, and partial success remain distinguishable in the result.

## Shell/control protocol

Add one “Airplane mode (local radio policy)” row to the existing network/Bluetooth quick-controls
surface. Its switch dispatches the typed airplane intent action; it is not a direct pair of
uncoordinated Wi-Fi/Bluetooth toggles. Extend the existing snapshot wire encoding and action
decoder for the typed operation, preserving unknown-action/error behavior and generation checks.
The projection uses observed states plus operation phase/results: show pending per radio, clearly
name partial failure, and label the policy local (not system-wide). Disable or explain an
unavailable control rather than imply unsupported radios were changed. Existing individual radio
controls remain available and their external changes participate in the compare-before-restore
rule.

No tests authored or run; no compilation performed. Parent must apply this contract across the
listed owners and arrange later authorized verification.

## Airplane next slice

The typed `SystemAction::SetBluetoothPowered { powered }` action now provides the per-adapter
Bluetooth request primitive. Remaining work is a distinct typed airplane-intent action and snapshot
operation state, coordinating observed Wi-Fi/Bluetooth changes and restoring only radios this
feature changed after compare-before-restore against observed values. Adapter availability and
service-generation changes must fence stale state; airplane-off must preserve external changes.
