# q03-unwrap-render-compiler
STATUS: DONE

Crate crates/flamewm-render-compiler/src (81 hits).

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
| `crates/flamewm-render-compiler/src/html.rs:106,149` | Runtime `unwrap()` calls guarded by stack invariant: initialized with root; closing tags reject `stack.len() <= 1` before `last()`, and unclosed-tag branch requires `stack.len() != 1`; hence stack is nonempty. | No change; provably infallible by local control flow. | None |
| `crates/flamewm-render-compiler/src/**` | Remaining matches are test-only, `unwrap_or*`/`unwrap_or_else` fallbacks, or otherwise not runtime panic unwraps; no vendor precedent was needed. | No production edits; no test addition warranted. | No changes to validate. |

PASS — `rg -n 'unwrap|expect\\(' crates/flamewm-render-compiler/src` confirmed matches and source review established no reachable unguarded production unwrap requiring repair. Vendor precedent: none. No builds/tests were run per brief; all edits: UNBUILT (unit-record only).
