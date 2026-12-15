V21-DONE
# L351 bluetooth multi-adapter snapshot

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-integrations-linux/src/bluetooth.rs uses a fixed DEFAULT_ADAPTER hci0. Enumerate adapters via ObjectManager GetManagedObjects, pick the powered/first adapter dynamically, and keep action routing (Remove/Trust/Pair) pointed at the adapter that owns the device path. Wire snapshot and actions.

## Evidence

- Current source: `crates/flamewm-integrations-linux/src/bluetooth.rs`, especially
  `BluetoothState::from_managed_objects`, `absorb`, `perform_action`, and `device_op_message`.
  `GetManagedObjects` previously populated only `/org/bluez/hci0`; all device actions likewise
  unconditionally used `hci0`.
- Reference scan: `.vendor/cosmic-epoch/cosmic-settings/subscription/bluetooth.rs` has object
  manager-based adapter/device subscriptions; no applicable revision/license metadata or exact
  adapter-selection policy was established, so no upstream precedent was used.

Status: landed (source-only; not compiled or tested).

Files changed:
- `crates/flamewm-integrations-linux/src/bluetooth.rs`: choose a powered adapter, then the
  lexicographically first available adapter, for each managed-object snapshot; route device
  actions to the adapter that owns a matching current device path.
- `docs/fusion/v21-units/L351-bluetooth-adapter-discovery.md`: recorded evidence, delivery and
  residual observations.

Blockers: none for the implemented snapshot/action path. `BluetoothSnapshot` represents one
adapter, so additional adapters are not simultaneously exposed. The rfkill cache is still sampled
for `hci0` at construction and does not follow a newly selected adapter.

Next worst problems found: make rfkill state follow the selected adapter without synchronous
filesystem work on snapshot reads; handle adapter hotplug/reselection from signals without waiting
for a full service restart.

Future acceptance observations: with two adapters, the snapshot selects a powered adapter over an
unpowered one and deterministically chooses the first path when none are powered; Pair, Trust and
Remove target the selected device's owning adapter; selected-adapter removal/hotplug transitions
to a valid remaining adapter; rfkill state reflects the selected adapter.
