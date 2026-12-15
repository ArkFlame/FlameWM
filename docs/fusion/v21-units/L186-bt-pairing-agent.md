V21-OPEN
# L186-bt-pairing-agent

## Ownership
May edit crates/flamewm-integrations-linux/src/** bluez agent code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
BlueZ agent: RequestConfirmation/DisplayPasskey/RequestAuthorization answered through the shell dialog with 30 s timeout and cancel; verify every method returns an error path on timeout.

## Evidence

- Route: all FlameWM work -> `flamewm-source-first`; Rust state/event boundaries -> `flamewm-rust-systems`; reference inspection -> `flamewm-reference-mining`; required task tooling restrictions -> `no-adhoc-scripts`; coding review -> `lean-code`. Workspace version is `0.2.48` (`Cargo.toml`); `scripts/version` was read but not run because it invokes prohibited Python.
- Contract/source read: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/{README,CONTRACTS,JOBS,PROTOCOL}.md`, this unit file, and current Bluetooth pairing source.
- Current implementation evidence: `crates/flamewm-integrations-linux/src/bluetooth_agent.rs:170-217` expires queued decisions as `Decision::Reject`; `:233-241` cancels all queued decisions as `Decision::Cancel`; `:269-295` maps reject/cancel to BlueZ error replies; `:371-414` queues decision calls and handles agent `Cancel`/`Release`; `:547-550` retains the production timeout unless explicitly changed; `:590-667` expires and flushes replies. The default timeout is 30 seconds (`:40-43,147-150`). `crates/flamewm-integrations-linux/src/bluetooth_agent/e2e_tests.rs:232-236` covers only a shortened PIN timeout, but this task forbids running or authoring tests.
- The shared shell card already shows confirmation and authorization prompts and offers cancel: `crates/flamewm-shell/src/app/bluetooth_session.rs:25-65,108-138`; the projected `DisplayPasskey` notice is acknowledged immediately as a BlueZ display-only method, then shown in the card (`bluetooth_agent.rs:403-405,413-437`; `crates/flamewm-shell/src/projection/bluetooth.rs:118-128`). The 30-second queue timeout applies to decision requests, not display notices.
- New source-confirmed boundary issue: `crates/flamewm-shell/src/app/bluetooth_session.rs:115-118,123-133` routes both `bluetooth.reject` and `bluetooth.cancel` to `bluetooth_reject`, which sends `Decision::Reject`; `Decision::Cancel` is supported by the integration agent, but the shell call site is outside this unit's ownership (`crates/flamewm-integrations-linux/src/**`). Fixing the user-cancel distinction requires a separately assigned shell owner. Do not change backend timeout/reply behavior to disguise this caller mismatch.
- Reference scan: local `.vendor` search did not identify the cited `.vendor/vela-main/bluetooth/src/agent.c`; no reference-derived behavior was used. No production edit is justified within the assigned integration-only paths: timeout and BlueZ-initiated cancellation paths exist, while the next actionable issue is in the unowned shell caller.

## Completion

- Status: partial; `V21-OPEN` remains because no useful production code change was warranted within the assigned paths.
- Files changed:
  - `docs/fusion/v21-units/L186-bt-pairing-agent.md` — recorded route and current-source evidence, outcome, restrictions, and deferred acceptance observations.
- Blockers: the `bluetooth.cancel` shell action is owned by `crates/flamewm-shell/src/app/bluetooth_session.rs`, outside this unit's permitted paths. The explicit no-build/no-test restriction prevents executing the existing timeout scenario; test authoring is also prohibited.
- Next worst source-confirmed problem found: user-triggered cancel is answered as `Rejected`, not `Canceled`, due to the shell action routing at `bluetooth_session.rs:115-118,123-133`. Assign to the shell owner; have it call the existing agent `Decision::Cancel` path for cancel while preserving Reject for explicit decline. Afterward, consider coverage for each decision method's timeout, once test authoring is authorized.
- Future acceptance observations (not tests): verify each decision method returns `org.bluez.Error.Rejected` after the configured timeout; verify BlueZ cancellation and user-triggered cancel return `org.bluez.Error.Canceled`, while explicit decline returns `org.bluez.Error.Rejected`; verify `DisplayPasskey` is displayed and acknowledged without waiting for a decision; verify the shell dialog closes/clears stale prompt state after timeout and service loss.
- Commands: read-only `Read`/`rg`/`grep` inspection and one assigned-file edit; no git, Cargo, builds, tests, runtime launch, scripts, Python, installs, or host changes invoked.
