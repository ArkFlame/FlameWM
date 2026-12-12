V21-DONE
# L35-nm-wifi-model-r3

## Ownership
flamewm-api system.rs NetworkSnapshot DTO, flamewm-integrations-core/linux network_manager/**, network_slot.rs, rfkill, shell network projection consumers. Read L02-networkmanager-radio.md and L02-networkmanager-radio.hub.md and APPLY the hub request yourself.

## Mission
Raw-byte SSID + NM device/AP object path + security identity end to end; hardware-block and adapter identity in the snapshot; profile matching by SSID+security; confirmed WirelessEnabled toggle; bounded per-adapter RequestScan on open/refresh; airplane intent/restore of only radios this feature changed; fix every consumer and match you break.

## Handoff sections
4, 11 (N01-N08)

## Evidence

- Required route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, and `flamewm-reference-mining`.
- Read `AGENTS.md`, V21-HANDOFF sections 3–12, `docs/ARCHITECTURE.md`, workspace
  harness/routes/version source, and `.agents/{README,CONTRACTS,JOBS}.md`.
- Did not run `scripts/version`; its implementation invokes prohibited Python.
- Read `L02-networkmanager-radio.md`, `L02-networkmanager-radio.hub.md` and the
  previous `L21-nm-wifi-model-r2.md`; applied the hub request in the paths this
  unit owns and routed the remaining `flamewm-control-wire` codec change (owned
  by L46) through `docs/fusion/v21-units/L35-nm-wifi-model-r3.hub.md`.
- Inspected current source: `flamewm-api/src/system.rs`,
  `flamewm-integrations-core/src/network.rs`,
  `flamewm-integrations-linux/src/network_manager/{mod.rs,reply.rs,actions.rs,rules.rs,network_slot.rs}`,
  `flamewm-shell/src/{projection/network.rs,taskbar/status/network.rs}`,
  `flamewm-shell-core/src/lib.rs` and the wire consumers in `flamewm-control-wire`.
- Source-confirmed defects fixed: AP SSID was collapsed to lossy `String` for matching;
  saved profiles matched by display SSID only; every AP row targeted the first Wi-Fi
  device; one adapter's AP-list reply erased other adapters' APs; removed adapters
  stayed addressable; scan was requested while Wi-Fi was disabled/hard-blocked and for
  devices that cannot scan; the Wi-Fi toggle had no pending target and wrote the
  property even when hard blocked.
- `.vendor` contains no `plasma-nm` tree; no external precedent/revision/license
  was available to record, so no reference was used.
- Only read-only source tools and `rustfmt --check` (permitted noncompiling
  formatter) were run. Nothing was compiled or tested.

## Status

landed (partial on airplane intent/restore and the multi-adapter selector): the
shared raw-SSID/security/adapter identity now flows from the NM parser through the
core model into the API DTO and the shell projection; hardware-block state, saved
profile compatibility, scan eligibility and the confirmed toggle are implemented.
Airplane intent/restore and the adapter selector need UI paths owned by other
units (no dead control was added).

## Files changed

- `crates/flamewm-api/src/system.rs` — `NetworkSecurity` identity enum; AP DTO carries raw SSID bytes, reporting device path and security; snapshot carries hardware-block state and pending Wi-Fi target.
- `crates/flamewm-integrations-core/src/network.rs` — `AccessPoint` identity fields and the shared `security_compatible` profile/AP policy.
- `crates/flamewm-integrations-linux/src/network_manager/mod.rs` — saved-profile identity map, per-device state, adapter per AP, hardware/pending plumbing and byte/security-aware known matching.
- `crates/flamewm-integrations-linux/src/network_manager/reply.rs` — raw SSID/security parsing, profile identity parsing, `WirelessHardwareEnabled`, adapter-scoped AP retention, removed-device invalidation, pending-toggle settling.
- `crates/flamewm-integrations-linux/src/network_manager/actions.rs` — byte-accurate profile creation, adapter-correct AP lookup, SSID+security profile resolution, scan gating by radio/hardware/device state, confirmed toggle request.
- `crates/flamewm-integrations-linux/src/network_manager/tests.rs` — existing fixtures updated for the new fields (no new tests authored).
- `crates/flamewm-shell/src/projection/network.rs` — hardware-block/pending sentence, scan hidden while Wi-Fi is off or blocked, security identity in row details.
- `crates/flamewm-shell/src/taskbar/status/network.rs` — row carries security identity; shared short security label.
- `crates/flamewm-shell/src/quick_controls/host/tests.rs` — existing fixture defaulted for the new DTO field.
- `docs/fusion/v21-units/L35-nm-wifi-model-r3.hub.md` — exact `flamewm-control-wire` codec request for the parent (L46 owns that crate).

## Blockers

- `flamewm-control-wire` is owned by L46 in this batch; the new DTO fields do not
  cross the platform→shell wire until the parent applies the hub file. Until then
  the shell decodes empty bytes/`Unknown` security and default hardware state.
- Airplane intent/restore has no authoritative UI/control path in this unit's
  ownership; implementing it without a caller would be a dead control.
- Source-only contract prohibits compilation and tests; nothing was compiled or
  tested.

## Next worst problems found

- Airplane mode does not exist yet: a coordinator must remember pre-airplane radio choices and restore only the radios it changed, handling partial failure.
- The Connections popup has no adapter selector or interface-name display; AP identity now carries the device object path but the UI shows one flat list.
- Scan is only button-triggered; there is no scan-on-popup-open or staleness policy in the shell path.
- OWE/WEP access points are classified as secured and therefore prompt for a password they do not need; the new security enum can drive an honest no-secret path.
- `flamewm-shell-core::NetworkAccessPointRow` still drops the security/device fields; the details projection works around it in `flamewm-shell`.

## Future acceptance observations (not tests)

- Byte-distinct invalid UTF-8 SSIDs remain separately selectable while safely rendered; the same SSID with incompatible security is not marked saved.
- Same SSID/security on different AP paths stays separately selectable, and each row connects through the adapter that reported it.
- Removing an adapter removes its AP rows and makes their paths unaddressable.
- Hardware-blocked Wi-Fi reports blocked state, refuses the toggle and the scan, and never shows a requested toggle as confirmed; a pending toggle clears on the real property or a failed write.
- Saved-profile state requires matching raw SSID and compatible security; scan is requested only for eligible adapters while Wi-Fi is enabled.
- Airplane restoration (still open) changes only radios this feature changed and respects external changes; adapter selection (still open) preserves the chosen adapter.
