V21-DONE
# L97-airplane-apply

## Ownership
You own and may edit: crates/flamewm-api/src/system.rs, crates/flamewm-control-wire/src/action.rs, crates/flamewm-control-wire/src/reply.rs, crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml, crates/flamewm-integrations-linux/src/lib.rs, crates/flamewm-integrations-linux/src/airplane.rs (new), crates/flamewm-shell/src/quick_controls/host/audio_input.rs, ui/shell/network.html, crates/flamewm-shell/src/projection/network.rs. Re-read each file before editing (other units are finished there). Never stop for permission.

## Mission
Read L52-radio-airplane.hub.md and L70-bt-power-action.md (SetBluetoothPowered already landed end to end: copy that exact route for a new SystemAction::SetAirplaneMode(bool)). Implement airplane.rs: on enable, record which radios were on (Wi-Fi via the existing NM set-wireless action, Bluetooth via SetBluetoothPowered) in a small state file under the runtime dir, power both off; on disable, restore only the radios airplane turned off; report partial failure per radio. Add an Airplane toggle button to the Connections popup (network.html) with data-action network.airplane.toggle routed in audio_input.rs like bluetooth.trust.toggle, and project its pressed state from snapshot (derive: both radios off and state file present). Mark V21-DONE listing files; nothing compiled.

## Evidence

- `crates/flamewm-api/src/system.rs`: `SystemAction::SetAirplaneMode(bool)` and its debug output.
- `crates/flamewm-control-wire/src/action.rs`, `reply.rs`, and
  `crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml`: typed action encoding,
  decoding, method signature and unit reply recognition.
- `crates/flamewm-integrations-linux/src/airplane.rs`: local XDG runtime state and per-radio
  request error accumulation; initial-on intent is durably written before radio requests, and
  repeated enable calls retry shutdown for initially-on radios still observed on. Request acceptance
  does not update the snapshots or count as observed state; `lib.rs` dispatches through existing
  NetworkManager and BlueZ owners.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`,
  `ui/shell/network.html`, and `crates/flamewm-shell/src/projection/network.rs`: Airplane action,
  Connections control, and active-state projection from both observed radios plus the runtime file.
- `docs/fusion/v21-units/L52-radio-airplane.hub.md` and
  `docs/fusion/v21-units/L70-bt-power-action.md`: shared airplane requirements and landed BT
  power route.
- `.vendor/**`: scoped repository glob found no airplane reference; revision/license unavailable.

## Status

Source changes landed; no checks, builds or tests were permitted.

## Files

- `crates/flamewm-api/src/system.rs`
- `crates/flamewm-control-wire/src/action.rs`
- `crates/flamewm-control-wire/src/reply.rs`
- `crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml`
- `crates/flamewm-integrations-linux/src/lib.rs`
- `crates/flamewm-integrations-linux/src/airplane.rs`
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`
- `ui/shell/network.html`
- `crates/flamewm-shell/src/projection/network.rs`

## Blockers and next steps

- X11/Wayland backend control dispatch is outside this unit's ownership; parent must route the new
  action there for both backends.
- Confirmed-state reconciliation, external-change-aware restoration, per-radio result projection,
  and service/adapter generation fencing remain unimplemented.
- Static review and authorized compile/runtime verification remain; none was run here.
