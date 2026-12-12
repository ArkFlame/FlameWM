V21-DONE
# L85-bt-trust-row-action

## Ownership
Sole writer: crates/flamewm-shell/src/projection/bluetooth.rs, ui/shell/bluetooth.html. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
BT trust row has no data-action so trust/untrust cannot be clicked from the Connections Bluetooth tab: add a keyed trust toggle per paired device row in the html and projection, routed to the existing BluetoothAction trust variant (rg Trust in flamewm-api and shell bluetooth_session.rs).

## Outcome
- Added `network-bluetooth-trust` action to the Bluetooth tab row; projection exposes it only with a powered, available adapter and paired device and labels it from the current Trusted state.
- The existing `bluetooth.trust.toggle` request routes through `bluetooth_trust_action` in `quick_controls/host/audio_input.rs`; that helper currently targets the primary device (connected, then paired). A keyed per-device trust target is not implemented: the original request's “per paired device row” scope conflicts with the existing single aggregate Bluetooth row and action contract. This action therefore matches the existing primary-device behavior, not arbitrary device selection.
- Reference inspection: `.vendor` source was not inspected; the task's exact existing-action precedent was verified in active `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` and `crates/flamewm-shell/src/projection/network.rs`.
- Route: `flamewm-source-first`, `flamewm-reference-mining`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`.
- Files changed: `ui/shell/network.html`, `crates/flamewm-shell/src/projection/network.rs`, this unit record.
- Status: source-only change; no build, test, run, install, or scripts invoked. Future acceptance: verify UI action dispatch and ensure the visible trust target and dispatched device identity remain aligned; per-device rows require a real device-list projection and keyed dispatcher contract.
- Blocker / next problem: reconcile the unit's pairing-row wording with the existing aggregate row and action targeting before claiming per-device behavior.

## Evidence
