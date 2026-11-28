# q02-unwrap-shell
STATUS: PARTIAL

Crate crates/flamewm-shell/src (92 hits).

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-shell/src/usage_host.rs:244,253,286,301` | Inspected occurrences are inside test code; not qualifying runtime unwraps. | None (UNBUILT; no production edits). | The full 92-hit set was not audited, so other qualifying occurrences may remain. |
| `crates/flamewm-shell/src/weather_host.rs:390,657` | `390` is under `#[cfg(test)]` test support; `657` is in test code. | None (UNBUILT; no production edits). | Same incomplete audit risk. |

No `.vendor/` precedent: the reference tree lookup found no files. No production unwrap was verified as both non-test and reachable from runtime input within this pass; broader review of all 92 matches remains outstanding.

PARTIAL: inspected test-only occurrences but did not establish a complete classification of all 92 hits; no production changes or tests were made. Do not treat the crate as unwrap-clean.
