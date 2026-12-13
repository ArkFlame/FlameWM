V21-DONE
# L265-hunt-startup

## Ownership
May edit crates/flamewm-shell/src/startup.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-shell/src/startup.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Workspace version: `0.2.48` (`Cargo.toml`).
- Route: FlameWM source-first and Rust systems; loaded both skills. Read `AGENTS.md`,
  `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`,
  `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md`.
- Read all of `crates/flamewm-shell/src/startup.rs` and traced degraded-startup attach, signal
  registration, and retry scheduling.
- `crates/flamewm-shell/src/startup.rs:1157-1166`: if recovery bootstrap succeeded but registering
  its signal source failed (for example, reactor source registration rejects the fd), the old code
  logged the failure and claimed the bus was attached without rearming. Later snapshot changes
  then had no subscription. It now schedules the existing bounded retry chain and describes the
  bootstrap as applied rather than claiming signal attachment.
- Reference-first check: no vendor precedent was needed; this reuses the existing local
  `arm_bus_retry_attempt` mechanism.
- Route evidence is recorded here because the task forbids creating other files; required standalone
  runtime JSON ledger was not created.

## Status

- Status: partial.
- Files changed:
  - `crates/flamewm-shell/src/startup.rs` — retry bus attach when recovered signal-source
    registration fails; correct the success log.
  - `docs/fusion/v21-units/L265-hunt-startup.md` — record evidence, partial completion, and limits.
- Blockers: only one concrete defect met the source-evidence bar; no second or third fix was made
  rather than speculate. The assigned three-defect objective is incomplete.
- Next worst problems found: none promoted to a defect without stronger source evidence.
- Future acceptance observations: after a recovery signal-source registration failure, the existing
  retry chain should attempt reattachment; successful signal registration should deliver subsequent
  state changes. Verify retry exhaustion and confirm ordinary startup remains unchanged.
- Verification: static source review only. No tests, compilation, runtime, formatting, or git
  commands were permitted or run.
