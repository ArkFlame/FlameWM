V21-OPEN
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
- Inspected current NM source at
  `crates/flamewm-integrations-linux/src/network_manager/{mod.rs,reply.rs}`,
  core model `crates/flamewm-integrations-core/src/network.rs`, API DTO usage,
  and `docs/fusion/v21-units/L02-networkmanager-radio.hub.md`.
- Confirmed source still collapses AP SSID into display `String`; security and
  byte identity compatibility require the shared API change in the hub request.
- `.vendor` contains no `plasma-nm` tree; no external precedent/revision/license
  was available to record.

## Status

partial — useful source evidence and exact integration dependency are documented;
no production code landed because the required API hub is outside this unit's
ownership and cannot be safely completed in the owned paths.

## Files changed

- `docs/fusion/v21-units/L21-nm-wifi-model-r2.md` — route evidence, blocker,
  and future acceptance observations.

## Blockers

- Shared DTO/access-point model and consumers require parent integration per
  `docs/fusion/v21-units/L02-networkmanager-radio.hub.md`.
- Source-only contract prohibits compilation and tests; nothing was compiled or
  tested.

## Next worst problems found

- Current AP SSID parsing and known-profile matching remain lossy/display-string
  based; byte and security identity must be fixed with the shared hub.
- Snapshot lacks adapter/hardware-block details needed for truthful multi-adapter
  and rfkill state; inspect exact owning types after hub integration.

## Future acceptance observations (not tests)

- Byte-distinct invalid UTF-8 SSIDs remain separately selectable while safely
  rendered.
- Saved-profile state requires matching raw SSID and compatible security.
- Adapter/AP identity and hard-block state survive through the snapshot and
  consumers; radio changes reflect confirmed NetworkManager state only.
- Scans target only eligible adapters on open/explicit refresh and airplane
  restoration changes only radios this feature changed.
