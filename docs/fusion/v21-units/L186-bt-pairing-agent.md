V21-OPEN
# L186-bt-pairing-agent

## Ownership
May edit crates/flamewm-integrations-linux/src/** bluez agent code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
BlueZ agent: RequestConfirmation/DisplayPasskey/RequestAuthorization answered through the shell dialog with 30 s timeout and cancel; verify every method returns an error path on timeout.

## Evidence

- Route: all FlameWM work -> `flamewm-source-first`; Rust state/event boundaries -> `flamewm-rust-systems`; required task tooling restrictions -> `no-adhoc-scripts`; coding review -> `lean-code`. Workspace version is `0.2.48` (`Cargo.toml`); `scripts/version` was read but not run because it invokes prohibited Python.
- Contract/source read: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/{README,CONTRACTS,JOBS,PROTOCOL}.md`, this unit file, and current Bluetooth pairing source.
- Current implementation evidence: `crates/flamewm-integrations-linux/src/bluetooth_agent.rs:324-410` handles decision methods through `PromptQueue`; `:170-213` expires unanswered requests with `Decision::Reject`; `:487-645` dispatches BlueZ traffic and calls expiry during bus handling; `:656-664` flushes expiry replies. `crates/flamewm-integrations-linux/src/bluetooth_agent/e2e_tests.rs:232-236` records the existing short-timeout PIN scenario, but this task forbids running or authoring tests.
- The shared shell card already shows confirmation and authorization prompts and offers cancel: `crates/flamewm-shell/src/app/bluetooth_session.rs:25-65,108-138`; the projected `DisplayPasskey` notice is acknowledged immediately as a BlueZ display-only method, then shown in the card (`bluetooth_agent.rs:403-405,413-437`; `crates/flamewm-shell/src/projection/bluetooth.rs:118-128`). The 30-second queue timeout applies to decision requests, not display notices.
- Reference scan: `.vendor` search did not find the cited `.vendor/vela-main/bluetooth/src/agent.c`; no reference-derived behavior was used. No production edit is justified: the requested decision timeout/cancel paths already exist, and extending a timeout to the display-only method would change its semantics.

## Completion

- Status: partial; `V21-OPEN` remains because no useful production code change was warranted.
- Files changed:
  - `docs/fusion/v21-units/L186-bt-pairing-agent.md` — recorded route and current-source evidence, outcome, restrictions, and deferred acceptance observations.
- Blockers: none for source inspection; this unit does not own the shell dialog files. The explicit no-build/no-test restriction prevents executing the existing timeout scenario.
- Next worst source-confirmed issue: timeout coverage in the existing e2e scenario exercises `RequestPinCode` only (`crates/flamewm-integrations-linux/src/bluetooth_agent/e2e_tests.rs:232-236`), so other decision-method timeout behavior lacks direct scenario coverage. Future task may add this only when test authoring is authorized.
- Future acceptance observations (not tests): verify `RequestConfirmation`, `RequestAuthorization`, and `AuthorizeService` all return `org.bluez.Error.Rejected` after 30 seconds; verify user cancellation returns `org.bluez.Error.Canceled`; verify `DisplayPasskey` is displayed and acknowledged without waiting for a decision; verify the shell dialog closes/clears stale prompt state after timeout and service loss.
- Commands: read-only `rg`/file inspection only; no git, Cargo, builds, tests, runtime launch, scripts, or Python invoked.
