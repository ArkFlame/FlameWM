V21-DONE
# L352 bluetooth hardblock vs absent

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
BluetoothSnapshot conflates rfkill-blocked, absent adapter and BlueZ-unavailable. Add an additive field (e.g. blocked: bool) in crates/flamewm-api/src/system.rs, fill it from the rfkill read in flamewm-integrations-linux, encode/decode optional in flamewm-control-wire, and use it in shell network.rs to show the right reason text.

## Evidence

- `crates/flamewm-integrations-linux/src/bluetooth.rs`: existing sysfs reader checks soft and hard rfkill values and had folded the result into `available=false`.
- `crates/flamewm-control-wire/src/encode.rs` and `system.rs`: added `bluetoothBlocked`; decoding absent key defaults false for older peers.
- `crates/flamewm-shell/src/projection/network.rs::bluetooth_row_status`: blocked now displays a specific hardware-switch reason, while unblocked absent service/adapter stays hidden.
- Reference: `.vendor/vela-main/bluetooth/src/rfkill.c`; exact revision not established in checkout; SPDX license GPL-3.0-or-later. The file confirms soft and hard switch values are relevant; no code was copied.

## Status

- Status: landed (source-only).
- Changed paths: `crates/flamewm-api/src/system.rs` adds the snapshot field; `crates/flamewm-integrations-linux/src/bluetooth.rs` populates it from the existing rfkill read; `crates/flamewm-control-wire/src/encode.rs` and `system.rs` encode/decode compatibly; `crates/flamewm-shell/src/projection/network.rs` projects the distinct reason.
- Blockers: no builds/tests permitted. Existing struct literals in the shell test helper (`network.rs:1298`) and wire test (`crates/flamewm-control-wire/src/tests.rs:1534`) need the new field in the authorized test-maintenance phase; this unit did not edit tests.
- Next worst source-confirmed problem: rfkill state is sampled only at `BluetoothDeviceControl::connect`; live transitions are not observed.
- Future acceptance observations: blocked state is distinct from absent service/adapter; old peers decode to `blocked=false`; soft and hard blocks are represented; runtime block/unblock transitions must be observed through an explicitly owned event-driven refresh.
