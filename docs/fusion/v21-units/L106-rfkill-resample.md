V21-OPEN
# L106-rfkill-resample

## Ownership
Sole writer: crates/flamewm-integrations-linux/src/rfkill.rs (create if absent) and its single caller in lib.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery.

## Mission
Resample rfkill state after any SetBluetoothPowered or Wi-Fi radio action and on /dev/rfkill events, emit one snapshot revision bump only when soft/hard block flags changed.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded. Source-first and Rust event/ownership routes apply; no X11 route applies.
- Current authority: `crates/flamewm-integrations-linux/src/bluetooth.rs` samples `adapter_rfkill_blocked(DEFAULT_ADAPTER)` only in `BluetoothDeviceControl::connect`; its revision is only the BlueZ state's revision and comments explicitly say rfkill does not bump it. `crates/flamewm-integrations-linux/src/network_manager/reply.rs` derives Wi-Fi hardware state from NetworkManager properties.
- Action path: `crates/flamewm-integrations-linux/src/lib.rs::LinuxIntegrationRuntime::perform_action` dispatches Wi-Fi, Bluetooth, and airplane radio actions. The crate has no rfkill module/source. `LinuxIntegrationSource` and `watch`/`on_ready` in `lib.rs` expose only existing integrations.
- Event ownership: `crates/flamewm-wm-x11/src/runtime/mod.rs` registers each `LinuxIntegrationSource` with the reactor. The architecture contract assigns native event sources to `flamewm-reactor`; wiring a `/dev/rfkill` descriptor requires adding and registering a new source outside this unit's owned paths. A timer or blocking read in the integration provider would violate event-driven/fairness ownership.
- References: no vendor code was used to design or copy an implementation. Existing Bluetooth comments identify `.vendor/vela-main/bluetooth/src/rfkill.c`, but revision/license/provenance were not independently verified.

## Status

Status: partial (blocked before production edits; V21-OPEN remains open).

Files changed:
- `docs/fusion/v21-units/L106-rfkill-resample.md` — recorded current source evidence, scope blocker, and future acceptance observations.
- `docs/fusion/v21-units/L106-rfkill-resample.hub.md` — exact integration/reactor change needed to make `/dev/rfkill` readiness available to this unit.

Blockers:
- This unit owns only `crates/flamewm-integrations-linux/src/rfkill.rs`, its caller in `lib.rs`, and this unit record. Correct `/dev/rfkill` readiness requires a new reactor registration in `crates/flamewm-wm-x11/src/runtime/mod.rs` and native-source ownership under `crates/flamewm-reactor`; adding a polling timer, blocking read, or shadow revision would not satisfy the requested event-driven semantics and would violate architecture ownership.

Next worst problems found:
- Bluetooth rfkill status is sampled only once at provider construction, so later changes are not reflected without an event path.
- Wi-Fi hardware-block state currently follows NetworkManager property updates; reconcile it against rfkill events only through the established reactor-owned source.

Future acceptance observations (not tests):
- rfkill add/change/del events for Wi-Fi and Bluetooth trigger a nonblocking reactor turn; no event for unrelated radio types changes these snapshots.
- After an action, reread authoritative state; repeated identical flags do not bump the relevant published revision, and changed soft/hard flags cause exactly one bump.
- Missing or unreadable `/dev/rfkill` remains nonfatal and does not fabricate unblocked/blocked transitions; close/reopen and device disappearance do not leave stale state.

Verification: source inspection only; no build, test, runtime, or Git commands were run.

## Current pass findings

- Re-read the assigned files and current integration call path. `LinuxIntegrationSource` currently
  has only D-Bus-backed sources; `LinuxIntegrationRuntime::watch` and `on_ready` dispatch those
  providers. The WM registers those watches with the reactor in
  `crates/flamewm-wm-x11/src/runtime/mod.rs`.
- `BluetoothDeviceControl` captures `adapter_rfkill_blocked(DEFAULT_ADAPTER)` once during
  construction. Its published revision tracks BlueZ state only, and its snapshot overlays the
  cached data with the captured flag. Wi-Fi state is published by the NetworkManager provider.
- The WM already owns an event-driven kernel uevent registration for battery changes, but it is
  explicitly wired to power-supply messages and `refresh_power_sysfs_uevent`; it is not a
  documented rfkill event contract or safe to appropriate here.
- No `.vendor` rfkill source was inspected in this pass; the Bluetooth module's existing comments
  mention `.vendor/vela-main/bluetooth/src/rfkill.c`, but do not establish its revision or license.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, and `lean-code` loaded;
  source-first and Rust event-ownership routes apply; no X11 route applies. The existing
  `L106-rfkill-resample.hub.md` captures the exact integration/reactor API and registration request.
- Blocker remains architectural, not lack of permission or API exploration: implementing
  `/dev/rfkill` readiness needs the parent-owned `flamewm-reactor` source registration and
  `flamewm-wm-x11` dispatch. An integration-local timer, blocking read, private event loop, or
  unrelated battery-uevent reuse would violate the task contract and could not meet its event
  semantics. No production code can be safely landed within this unit's allowed paths until that
  hub change is applied.
- No files changed in this pass. No commands beyond permitted source reads/searches; no build,
  test, formatter, runtime, or Git operation was performed.

Next worst problems: Bluetooth rfkill is still sampled only at construction; Wi-Fi hardware block
state remains sourced from NetworkManager properties and cannot be reconciled from rfkill events
until the reactor-owned readiness source exists.
