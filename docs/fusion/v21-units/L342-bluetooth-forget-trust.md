V21-DONE
# L342 bluetooth forget and trust actions

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder or move existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/** and crates/flamewm-integrations-linux/src/bluez*/**: paired device rows need Forget (RemoveDevice on the adapter) and Trust toggle (Device1.Trusted) actions, routed like the Wi-Fi Forget slice (see commits ad90d6f43 and dfc325824 for the exact pattern: SystemAction variants, wire codec, platform validation, provider call, shell rows with two-step confirm). Implement the missing pieces end to end.

## Evidence

- Active implementation consulted: `crates/flamewm-api/src/system.rs` (typed `BluetoothDeviceOp` and validated address), `crates/flamewm-control-wire/src/action.rs` (pair/trust/untrust/remove codec), `crates/flamewm-integrations-linux/src/bluetooth.rs` (`SetTrusted` and adapter `RemoveDevice` messages, provider action), `crates/flamewm-platform/src/system.rs`, `crates/flamewm-integrations-linux/src/lib.rs`, `crates/flamewm-wm-wayland/src/control/service.rs`, and the shell quick-control event/projection paths.
- Reference search: no `.vendor/**` source files were present, so no vendor precedent or revision/license was used.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`, and `lean-code`.

## Status

- Status: landed (source-only; uncompiled and untested).
- `crates/flamewm-shell/src/projection/network.rs`: projects up to five paired devices, shows actual Connected/Paired and trusted state, resolves row actions by paired-device identity, and renders a truthful overflow note.
- `crates/flamewm-shell/src/projection.rs`: exports the Bluetooth row projection/action helpers.
- `crates/flamewm-shell/src/quick_controls/host/projection.rs`: wires paired-device projection and forget confirmation state into the Connections popup.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`: routes per-row trust toggle and confirmed remove actions into existing typed system actions.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs`: adds identity- and revision-bound two-step forget confirmation; unavailable/off adapters cannot arm it.
- `crates/flamewm-shell/src/quick_controls/host/snapshot.rs`: stores the pending Bluetooth forget identity.
- `crates/flamewm-shell/src/quick_controls/host/tick.rs`: clears pending confirmation on changed system state.
- `crates/flamewm-platform/src/system.rs`: validates device address, current adapter/device presence, and paired state before forwarding trust/forget writes.
- `ui/shell/network.html`: adds paired-device rows, trust/forget actions, and a bounded compact Bluetooth layout.
- Blockers/limits: no compile or runtime proof permitted. The existing integration models only `hci0`, and the popup exposes five rows; additional paired rows are explicitly disclosed, not actionable there.
- Next source-confirmed work: add multi-adapter BlueZ snapshots/actions (the current control is fixed to `DEFAULT_ADAPTER` in `crates/flamewm-integrations-linux/src/bluetooth.rs`) and a bounded way to manage paired devices beyond the five popup rows.
- Future acceptance observations (not tests): trust text must follow the confirmed `Device1.Trusted` property; Forget must require the second activation for the same address and revision and issue `Adapter1.RemoveDevice`; adapter/device state changes must discard pending confirmation; unavailable/off adapters must not expose actionable controls; overflow must remain truthful.
