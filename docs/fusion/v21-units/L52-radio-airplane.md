V21-OPEN
# L52-radio-airplane

## Ownership
flamewm-integrations-core/linux rfkill + network radio state, shell network/bluetooth airplane row (L35/L22 edit DTOs; re-read).

## Mission
Truthful airplane intent: remember only radios this feature changed, restore if no external change, partial failure shown, label as local radio policy if no host API; never touch Ethernet/VPN.

## Handoff sections
4 (N04)

## Evidence

- Route evidence: `ALL FlameWM work` (`flamewm-source-first`), architecture boundary (`flamewm-semantic-modularization`), Rust API/event work (`flamewm-rust-systems`), and `lean-code` loaded; see `.opencode/ROUTES.md` lines 7-10 and 18-28. `no-adhoc-scripts` loaded for bounded source inspection.
- Read `AGENTS.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `docs/ARCHITECTURE.md`, `docs/fusion/V21-HANDOFF.md` sections 0, 4 (N04), 10-12, and this unit. Version script inspected but not run because it invokes Python, forbidden by the task.
- Current-source evidence: `crates/flamewm-api/src/system.rs` has only `NetworkSnapshot::{wifi_enabled,wifi_hardware_enabled,wifi_pending}`, `BluetoothSnapshot::{available,powered}`, and `SystemAction::SetWifiEnabled`; `crates/flamewm-integrations-linux/src/network_manager/actions.rs` queues only the Wi-Fi toggle for radio power. Bluetooth has observed `Powered` state but no adapter-power action. No airplane implementation is present in the scanned active API/integration/shell references.
- The requested behavior requires shared API DTO/action changes and shell control wiring beyond this unit's owned paths; integrations-linux alone cannot preserve feature-owned prior states, detect external changes, represent partial failure, and restore both radios. Unit ownership explicitly points to L35/L22 DTO edits, but those are not owned here.
- Source-only useful slice cannot land within ownership without inventing a shadow airplane model that would not be connected to the canonical API or UI. No production files changed; no reference implementation was copied.

## Ending

- Status: BLOCKED (no useful independently landable slice within assigned ownership).
- Changed files:
  - `docs/fusion/v21-units/L52-radio-airplane.md` — records source findings, route evidence, limits, and required next implementation scope.
  - `docs/fusion/v21-units/L52-radio-airplane.hub.md` — created shared-owner proposal for safe local airplane radio policy.
- Blockers: no useful production code landed; parent must apply the shared-owner contract in `docs/fusion/v21-units/L52-radio-airplane.hub.md`.
- Next worst source-confirmed problems: no canonical airplane intent/restore state; no BlueZ adapter power action; existing wifi-only action dispatch cannot atomically represent partial radio outcomes.
- Future acceptance observations: airplane activation changes only supported Wi-Fi/Bluetooth radios; stores only states changed by the feature; restoration occurs only while current state still matches the feature's last write; externally changed radio state is left untouched; partial failures remain visible and actual state stays authoritative; UI labels this as local radio policy when no host-wide airplane API exists; Ethernet and VPN remain unchanged.
- Commands/checks: read-only `rg` and `Read` source inspection only; no build, tests, formatter, runtime, or other verification run per assignment constraints.
