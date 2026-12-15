V21-DONE
# L792 wifi forget saved network wiring

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. A feature that is fully wired end to end, up to ~120 changed lines across at most 3 files. Do NOT change signatures/return types of shared fns, tested comparators, constants, existing key semantics; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant sections first. Write file:line evidence of the missing piece BEFORE editing. If after max 10 files the piece exists already, record that and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Handoff section 4: Wi-Fi saved-network Forget. Verify the saved list row action routes to the NetworkManager delete connection call; wire any missing link from row action to helper request to result state (no optimistic success).

Evidence before edit:
- `crates/flamewm-shell/src/projection/network.rs:284-313` projects saved rows and per-row Forget action text; `audio_input.rs:182-213` maps confirmed `network.saved.forget.<slot>` to `SystemAction::ForgetWifiProfile`.
- `helper_events.rs:348-368` requires two-step confirmation, enqueues the action, and clears confirmation; `run.rs:218` consumes the resulting action outcome.
- `network_manager/actions.rs:198-202` checks profile identity/generation and queues NetworkManager `Delete` as `PendingRequest::ForgetProfile`; `reply.rs:888-893` refreshes saved profiles after successful reply.
- Defect: `reply.rs:792-795` consumes `PendingRequest::ForgetProfile` on a D-Bus error before the generation-checked failure branch at `reply.rs:819-825`, so failure result reconciliation never runs. No API addition or crate edge is needed.
- Reference search found no `.vendor` plasma-nm source; no upstream behavior was used.

Status: landed
Files changed:
- `crates/flamewm-integrations-linux/src/network_manager/reply.rs` — let failed Forget replies reach the current-generation reconciliation/degraded-state branch instead of being silently swallowed.
- `docs/fusion/v21-units/L792-wifi-forget-wiring.md` — recorded source evidence, scope, and future acceptance observations.
Blockers: none for source change; compilation/runtime verification prohibited.
Next worst problem found: asynchronous forget rejection only degrades general NetworkManager availability; it does not expose a specific user-facing failure reason.
Future acceptance observations: confirm the profile remains listed after a rejected Delete; confirm a successful Delete removes it only after NetworkManager's reply/signal refresh; exercise stale-generation failure without changing the newer snapshot.
