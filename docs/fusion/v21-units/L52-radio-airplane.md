V21-DONE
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
- Current-source evidence: airplane intent is already wired through `SystemAction::SetAirplaneMode`, shell `network.airplane.toggle`, and `LinuxIntegrationRuntime::perform_action`; `AirplanePolicy` persists the original Wi-Fi/Bluetooth states and avoids restoring a radio that is currently on. Its persisted-state parser previously treated malformed or truncated records as valid false values, potentially removing the only restore record without restoring radios.
- Changed `crates/flamewm-integrations-linux/src/airplane.rs`: strict parser requires exactly two `0`/`1` fields and fails closed on malformed persisted state, preserving recovery data rather than silently interpreting corruption as both radios originally off.
- Reference-first check: searched `.vendor/**` for airplane references; no relevant implementation precedent was used. No reference code was copied.
- Current scope does not change shared DTOs, wire enums, or shell UI because those are already wired. Static trace also found radio setters queue asynchronous native operations; immediate disable-then-restore ordering before authoritative state updates remains a lifecycle risk for follow-up.

## Ending

- Status: landed (useful strict restore-state validation; broader airplane lifecycle remains incomplete).
- Changed files:
  - `crates/flamewm-integrations-linux/src/airplane.rs` — rejects malformed saved radio state instead of silently losing restoration intent.
  - `docs/fusion/v21-units/L52-radio-airplane.md` — records evidence, result, residual risk, and future acceptance observations.
- Blockers: no verification is permitted; async radio writes can race a rapid airplane disable before updated snapshots arrive.
- Next worst source-confirmed problems: airplane apply/restore can enqueue opposite operations against stale snapshots; reconcile local intent against confirmed radio properties and retain recovery state until writes settle. Bluetooth setter also returns success without a write when rfkill is blocked, so callers cannot distinguish blocked from already-satisfied state.
- Future acceptance observations: airplane activation changes only supported Wi-Fi/Bluetooth radios; stores only states changed by the feature; restoration occurs only while current state still matches the feature's last write; externally changed radio state is left untouched; partial failures remain visible and actual state stays authoritative; UI labels this as local radio policy when no host-wide airplane API exists; Ethernet and VPN remain unchanged.
- Commands/checks: bounded `rg`, `sed`, and `Read` source inspection; no build, tests, formatter, runtime, Python, or git run per assignment constraints. Nothing was compiled or tested.
