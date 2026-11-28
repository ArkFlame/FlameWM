# q01-unwrap-platform
STATUS: PARTIAL

Crate crates/flamewm-platform/src (175 panic-prone hits in docs/PANIC_PROFILE.md): fix the runtime-reachable ones.

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-platform/src/host/displays.rs:212` | `expect("persist")` is inside a `#[test]` helper (`successful_persist_writes_the_output_key`), not runtime-reachable. | None; skipped as test-only. | None; no production edit. |

No `.vendor/` precedent consulted. Every edit is UNBUILT; this result-file update is not a production edit. The recursive `rg` search found 469 `unwrap`/`expect` occurrences across 35 source files; they were not all proven non-test/runtime-reachable or reviewed against runtime input, so no production site was changed.

PARTIAL: The scoped triage did not establish which remaining panic-prone hits are runtime-reachable; complete per-hit classification before making production changes.
