V21-DONE
# L21-nm-wifi-model-r2

## Ownership
flamewm-api system.rs NetworkSnapshot DTO, flamewm-integrations-core/linux network_manager/**, network_slot.rs, rfkill, shell network projection consumers. Read L02-networkmanager-radio.md and L02-networkmanager-radio.hub.md and APPLY the hub request yourself.

## Mission
Raw-byte SSID + NM device/AP object path + security identity end to end; hardware-block and adapter identity in the snapshot; profile matching by SSID+security; confirmed WirelessEnabled toggle; bounded per-adapter RequestScan on open/refresh; airplane intent/restore of only radios this feature changed; fix every consumer and match you break.

## Handoff sections
4, 11 (N01-N08)

## Evidence

- Required route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, and `flamewm-reference-mining`.
- Read `AGENTS.md`, V21-HANDOFF sections 3-12, `docs/ARCHITECTURE.md`, the unit file, and
  `docs/fusion/v21-units/L02-networkmanager-radio{,.hub}.md`.
- Did not run `scripts/version`; its implementation invokes prohibited Python.
- Current source inspected: `crates/flamewm-integrations-linux/src/network_manager/{mod,reply,actions,rules}.rs`,
  `crates/flamewm-integrations-linux/src/{airplane,network_slot,lib}.rs`,
  `crates/flamewm-integrations-core/src/network.rs`, `crates/flamewm-api/src/system.rs`,
  `crates/flamewm-shell/src/{projection/network,taskbar/status/network,quick_controls/host/audio_input}.rs`,
  and `crates/flamewm-control-wire/src/{system,encode,tests}.rs`.
- L02 hub request status: the requested DTO extension is already present in current source -
  `NetworkAccessPointSnapshot` carries `device_path`, `ssid_bytes` and `security`;
  `AccessPoint` mirrors it; the Linux parser keeps raw SSID bytes and derives
  `NetworkSecurity`; saved-profile matching compares SSID bytes plus
  `security_compatible`. No further API edit was needed.
- Source-confirmed remaining gaps landed here: a failed `WirelessEnabled` write settled the
  provider pending flag but never republished it, leaving the UI pending forever; `RequestScan`
  had no per-adapter throttle; the shell Wi-Fi toggle ignored the pending target; the airplane
  record silently treated a malformed file as all-off and did not remember radios switched off
  by a later airplane request.
- Reference-first: no `.vendor` precedent was used. The airplane record is product-local
  user-intent state, and the NM D-Bus semantics are already encoded in current source; no
  external revision/license claim is made.

## Status

landed - four source-confirmed defects fixed in owned paths, plus one shared-hub request.

## Files changed

- `crates/flamewm-integrations-linux/src/airplane.rs` - strict record parsing; remember radios
  turned off by a later airplane request so restore touches only changed radios.
- `crates/flamewm-integrations-linux/src/network_manager/mod.rs` - per-adapter scan throttle map
  and `MIN_SCAN_INTERVAL`.
- `crates/flamewm-integrations-linux/src/network_manager/actions.rs` - skip recently scanned
  adapters, keep the cached scan, record the request time per adapter.
- `crates/flamewm-integrations-linux/src/network_manager/reply.rs` - republish after a failed
  Wi-Fi write settles pending; settle on a confirmed matching target; prune throttle entries with
  removed adapters and on owner changes.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` - Wi-Fi and airplane toggles follow
  the pending target while a write is unconfirmed.
- `docs/fusion/v21-units/L21-nm-wifi-model-r2.hub.md` - exact control-wire change for the lost
  AP identity, hardware-block and pending fields (shared hub, parent applies).
- `docs/fusion/v21-units/L21-nm-wifi-model-r2.md` - this record.

## Blockers

- `crates/flamewm-control-wire` is outside this unit's owned paths and currently does not compile
  against the extended DTO (incomplete struct literals in `system.rs` and `tests.rs`), and its
  wire encoding drops `device_path`, `ssid_bytes`, `security`, `wifi_hardware_enabled` and
  `wifi_pending`. Exact change is in `L21-nm-wifi-model-r2.hub.md`; the parent must apply it or
  route it to the control-wire owner.
- Source-only contract: nothing was compiled, formatted, or tested.

## Next worst problems found

- Connected adapter identity is still not in `NetworkSnapshot` for a hidden connected network:
  the adapter can be derived from the active AP's `device_path` only while that AP is in the
  scan. A `wifi_device_path` (or adapter list) would close N01 fully once a consumer exists.
- `queue_scan_requests` clears `ap_refresh_pending` on the first `RequestScan` reply or the first
  `LastScan` signal, not when every adapter's reply arrived; the new throttle bounds the cost,
  but per-adapter completion accounting would be more exact.
- `NetworkIntent::RequestSecret` from `NetworkController::request_connect_wifi` carries a
  placeholder `request_id: 0`; the real id is assigned later by `request_secret_from_agent`.
  The field is unused by callers, so removing it would make the contract honest.

## Future acceptance observations (not tests)

- Byte-distinct invalid UTF-8 SSIDs remain separately selectable while safely rendered.
- Saved-profile state requires matching raw SSID and compatible security.
- A failed Wi-Fi toggle returns to the confirmed state without a stuck pending switch.
- Repeated popup open/refresh inside ten seconds does not re-request a scan; after the window a
  refresh scans every eligible adapter.
- Airplane restore only changes radios the feature switched off; a malformed record is reported
  and kept instead of silently discarded; partial failure keeps the record for retry.
- Adapter/AP identity and hard-block state survive the WM-to-shell control wire once the hub
  request is applied; radio changes reflect confirmed NetworkManager state only.
