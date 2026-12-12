V21-OPEN
# L167-appearance-quota-default

## Ownership
May edit docs/fusion/V20-*.md and the quota code under crates/flamewm-integrations-linux/src/resource_*.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
V20 carry: verify resource quotas default OFF at every enable site; cite file:line; fix any default-on path.

## Route and source evidence

- Route evidence: `AGENTS.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `docs/ARCHITECTURE.md`, and sections 3–12 of `docs/fusion/V21-HANDOFF.md` were consulted. Skills loaded: `lean-code`, `no-adhoc-scripts`. Vendor reference inspected: `.vendor/plasma-desktop/applets/kickoff/` search results; unrelated to quota defaults.
- `crates/flamewm-platform/src/settings/product.rs:370` initializes `hard_quota_opt_in: false`; `crates/flamewm-platform/src/settings/stable.rs:174` maps the persisted `gameModeQuotasEnabled` value to that field.
- `crates/flamewm-platform/src/settings/types.rs:60-82` documents explicit opt-in; `runner_prefs` sets `quota_opt_in` only when `background_quota_percent.is_some()`.
- `crates/flamewm-integrations-linux/src/resource_runner.rs:619` forwards the preference; `resource_supervisor.rs:207-212` creates quota authority only when opted in and capable; `resource_backend.rs:125-126` requires the opt-in boolean to open `QuotaGate`.
- No default-on quota path found in the inspected source; no code change indicated. This is static source evidence, not runtime validation.

## Status

UNVERIFIED — owned review complete; no implementation change. No code compiled or tested, as required by the source-only constraint. Future acceptance: explicitly enabled preference may open quota authority only when capability checks pass; absent/false preference must never create it. Verify only in a later authorized phase.

## Evidence
