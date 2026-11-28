# q04-unwrap-integrations-linux
STATUS: PARTIAL

Crate crates/flamewm-integrations-linux/src (65 hits).

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
STARTED

| File:line | Finding | Change | Risk |
|---|---|---|---|
| crates/flamewm-integrations-linux/src/pulse.rs:734-881 | Every listed `expect` is inside `#[cfg(test)] mod`; not runtime input. | None. | None introduced. |
| crates/flamewm-integrations-linux/src/mpris.rs:739-902 | Every listed `expect` is inside `#[cfg(test)] mod`; not runtime input. | None. | None introduced. |
| crates/flamewm-integrations-linux/src/bluetooth_agent.rs:310 | Constant BlueZ error name construction; provably fixed literal, not an input-dependent failure. | None. | None introduced. |
| crates/flamewm-integrations-linux/src/** | Remaining matches were not individually classified in this pass; no production edits made. | None. | Eligible runtime unwraps may remain. |

Vendor precedent: none consulted; no implementation change was warranted by the classified matches. No edits to production code; therefore no edit marked UNBUILT.

PARTIAL: Classified representative test-only and constant cases, but did not verify each of the crate's 65 reported matches as non-test/reachable before editing. No Cargo or Git commands were run.
