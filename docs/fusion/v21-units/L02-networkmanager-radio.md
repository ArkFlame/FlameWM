V21-OPEN
# L02-networkmanager-radio

## Ownership
NetworkManager integration + rfkill/airplane abstraction (find: flamewm-integrations-linux network/rfkill, taskbar status/network projection model side).

## Mission
Adapter-aware Wi-Fi model (device+AP object path identity, raw SSID, security), confirmed WirelessEnabled/hardware block state, bounded per-adapter RequestScan on open/refresh only, connect/disconnect/forget with secret agent, truthful airplane intent+restore of only radios this feature changed, service restart/hotplug invalidation. Expose DTOs for L01.

## Handoff sections
4, 11 (N01-N08)

## Evidence

- Required route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`; source-only and
  no-adhoc-script restrictions respected.
- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`,
  `docs/ARCHITECTURE_EXCEPTIONS.toml`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and this unit file.
- Version script inspection: `scripts/version` invokes forbidden `python3`; it was not run.
- Current source reviewed: `crates/flamewm-integrations-linux/src/network_manager/{mod.rs,actions.rs,reply.rs,rules.rs}`,
  `crates/flamewm-integrations-linux/src/network_slot.rs`,
  `crates/flamewm-integrations-core/src/network.rs`, and
  `crates/flamewm-api/src/system.rs`.
- Source finding: AP identity is collapsed to lossy UTF-8 `String` in the D-Bus parser; saved
  profile matching is by SSID display string only. The relevant shell-facing DTO lives in the
  shared `flamewm-api` crate, outside this unit's named ownership. Exact parent integration request
  is in `docs/fusion/v21-units/L02-networkmanager-radio.hub.md`.
- `.vendor` contains no `plasma-nm` tree; no external precedent was used.

## Status

partial — no production implementation landed because the source-confirmed identity repair requires
the shared API DTO and consumers outside this unit's ownership.

## Files changed

- `docs/fusion/v21-units/L02-networkmanager-radio.hub.md` — exact cross-crate DTO and compatibility
  request for the parent.
- `docs/fusion/v21-units/L02-networkmanager-radio.md` — source evidence, blocker, and future
  acceptance observations.

## Blockers

- Shared API DTO and consumers are outside this unit's ownership; parent must apply the hub request.
- Source-only contract prohibited all compilation and tests; nothing was compiled or tested.

## Next worst problems found

- `NetworkSnapshot` exposes no hardware-block state or adapter identity, preventing an honest
  hard-block explanation and adapter-specific snapshot behavior for the UI.
- Current profile matching by rendered SSID does not verify security compatibility; covered by the
  hub request.

## Future acceptance observations (not tests)

- Invalid UTF-8 and byte-distinct SSIDs remain distinct in identity while rendering safely.
- Saved status matches only compatible SSID/security profiles.
- Hard-blocked Wi-Fi reports blocked state and does not represent a requested toggle as confirmed.
- Multi-adapter scans and connections preserve the selected adapter and AP identity.
