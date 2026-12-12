V21-DONE
# L22-bluez-model-r2

## Ownership
flamewm-integrations-linux bluetooth/BlueZ modules, pairing agent, flamewm-api bluetooth DTOs, shell projection/bluetooth.rs and quick_controls bluez host. Read L03-bluez-pairing.md first.

## Mission
Adapter-qualified device identity, single section per device, Powered/Discovering confirmation, discovery lifetime scoped to the visible tab, complete pair state machine on the existing sender-pinned agent, trust/disconnect/forget with consent, lock cancellation, service restart handling. Expose DTOs and wire them to the shell.

## Handoff sections
4, 11 (B01-B06)

## Evidence

- Route skills loaded this round: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization` (`.opencode/ROUTES.md`).
- Source traced this round: `crates/flamewm-integrations-linux/src/bluetooth.rs`
  (adapter/device mirror, owner-change recovery, request serialization),
  `.../bluetooth_agent.rs` (sender-pinned `Agent1`, queued prompts, name cache),
  `crates/flamewm-shell/src/app/bluetooth_session.rs` and
  `src/bluetooth_dialog.rs` (card model and key routing),
  `src/projection/network.rs` (`bluetooth_row_status`, `bluetooth_trust_action`,
  `project_bluetooth_row`), `src/quick_controls/host/{projection,audio_input}.rs`
  (Bluetooth tab projection and the trust-action host), and
  `crates/flamewm-api/src/system.rs` (`BluetoothDevice`, `BluetoothSnapshot`,
  `BluetoothDeviceOp`, `BluetoothDeviceAction`).
- Concurrent shared-checkout edit: `bluetooth.rs` gained a `NameOwnerChanged`
  match rule and `owner_changed` resubscribe while this unit was reading it. That
  work was preserved and refined (one object-list request instead of re-adding
  match rules; state clears only on owner loss).
- Reference: no new `.vendor/**` source was consulted this round. The existing
  `.vendor/vela-main/bluetooth/src/agent.c` precedent for
  RegisterAgent/RequestDefaultAgent/unregister-on-teardown remains cited from the
  prior round; its exact revision and license are still not established, so no
  provenance claim is made. BlueZ `Agent1`/`Adapter1`/`Device1` semantics were
  taken from the existing source comments and message shapes, not a vendored copy.

## Closeout

- Status: landed (source-only); nothing compiled or tested.
- Files changed:
  - `crates/flamewm-integrations-linux/src/bluetooth.rs` -- recover from a BlueZ
    owner change (clear stale adapter/device state on loss, request one fresh
    object list on return without re-adding match rules); clear devices when the
    adapter object disappears; keep the object-list request serialized.
  - `crates/flamewm-integrations-linux/src/bluetooth_agent.rs` -- `Cancel` and
    `Release` retire every pending prompt as `Canceled` (and hide the notice);
    BlueZ owner loss cancels prompts and clears cached device names/lookups;
    owner return re-registers the agent and resets the sender pin; a new
    decision prompt supersedes a display notice; the bounded name cache evicts
    an entry instead of re-asking for the same device every turn.
- Blockers: multi-adapter identity needs a DTO/wire change (`BluetoothDeviceAction`
  carries only an address and the fixture pins `hci0` scoping); `Discovering`,
  discovery-session ownership, power toggle, battery, and connect/disconnect need
  new DTO fields, wire mapping, and UI nodes whose golden layout hashes cannot be
  regenerated under the source-only rule; the session lock fact is not available
  to the shell, so lock cancellation has no observable source.
- Next worst problems (source-confirmed):
  - `BluetoothState` follows only `/org/bluez/hci0`; a system whose only adapter
    is `hci1` shows nothing, and the existing fixture pins that scoping.
  - `rfkill_blocked` is sampled once in `BluetoothDeviceControl::connect`, so a
    row hidden by an rfkill block stays hidden after unblock until restart.
  - `network-bluetooth-row` has no `data-action`, so `bluetooth.trust.toggle`
    (`audio_input.rs`) and `bluetooth_trust_action` are unreachable from the UI;
    wiring it changes `network.html` and its golden layout hashes.
  - `Discovering` never reaches the snapshot and no discovery start/stop action
    exists, so tab-scoped discovery lifetime is not representable.
- Future acceptance observations (not tests, not claims): multiple adapters and
  hotplug; discovery start/stop scoped to the visible Bluetooth tab; power-toggle
  confirmation; PIN/passkey entry and display, confirm, authorize,
  reject/cancel/timeout; trust/forget with consent; connected-vs-paired dedup;
  battery only when real; audio handoff through the mixer; BlueZ restart during
  pairing; lock privacy; no duplicate device rows and no false
  Powered/Discovering state.
- Checks: none. Static review only; no build, test, clippy, fmt, runtime or git
  command was run.
