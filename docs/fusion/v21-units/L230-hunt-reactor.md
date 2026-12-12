V21-DONE
# L230-hunt-reactor

## Ownership
May edit crates/flamewm-reactor/src/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in reactor event sources (fd registration, EINTR, timer drift, wake coalescing). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, and `no-adhoc-scripts`; version is `0.2.48` from `Cargo.toml`, edition 2024 and MSRV 1.89. Read the applicable governance, handoff, architecture, contracts, routes, and source files. `.vendor/**` was absent, so no upstream precedent was used.
- `crates/flamewm-reactor/src/child_pipe.rs:470-488`: `poll` returning `EINTR` was treated as not writable. A signal interrupting a partial socket-line write therefore caused a false timeout and stream shutdown instead of retrying within the existing patience deadline. Retry `EINTR` against the remaining deadline.
- `crates/flamewm-reactor/src/lib.rs:148-161`: an overflowing `Instant::checked_add(wait)` returned `now`, making a repeating timer immediately due after an exceptionally large delay. Fallback schedules from the original anchor where representable, otherwise a bounded future retry.
- `crates/flamewm-reactor/src/timeline.rs:143-179`: `start_towards` accepted out-of-range or non-finite spans; zero-duration progress returned the invalid target directly, violating the documented `[0, 1]` progress contract. Clamp finite endpoints and map non-finite endpoints to zero.
- Changed files:
  - `crates/flamewm-reactor/src/child_pipe.rs` — preserve the socket write wait across interrupted polls.
  - `crates/flamewm-reactor/src/lib.rs` — avoid an immediately-due repeating timer on representational overflow.
  - `crates/flamewm-reactor/src/timeline.rs` — keep transition endpoints within the documented progress range.
  - `docs/fusion/v21-units/L230-hunt-reactor.md` — record evidence, status, blockers, and deferred acceptance.
- Status: landed. Blockers: source-only task forbids compilation and tests; changes remain uncompiled and untested. No reference precedent because `.vendor/**` was absent.
- Next worst source-confirmed problems: none established within this bounded pass; continue examining fd readiness/hangup semantics and wake-slot lifetime with callers before changing them.
- Future acceptance observations (not tests): interrupt a partial socket write and observe completion or deadline-respecting timeout; schedule a repeat beyond representable `Instant` range and confirm it does not spin immediately; inspect active and zero-duration transitions with out-of-range and non-finite endpoints and confirm reported progress remains in `[0, 1]`.
