# q06-unwrap-geometry-shape
STATUS: DONE

crates/flamewm-wm-x11/src/frame/geometry_shape.rs (20) and flamewm-ui-x11/src/surface_runtime.rs (9).

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-wm-x11/src/frame/geometry_shape.rs:305-306` | All 20 reported `unwrap`/`expect` hits occur inside the `#[cfg(test)] mod tests`; none is reachable from runtime input. | None; production edits: 0. | UNBUILT; no production behavior changed. |
| `crates/flamewm-ui-x11/src/surface_runtime.rs:853-854` | All 9 reported `expect` hits occur inside the `#[cfg(test)] mod intrinsic_tests`; none is reachable from runtime input. | None; production edits: 0. | UNBUILT; no production behavior changed. |

No `.vendor/` precedent was needed because all candidates are test-only. No tests, builds, or runtime checks were run, as prohibited by the brief.

PASS — investigation confirmed every reported hit is within a test-only module, so all candidates are excluded by the non-test runtime-input gate; no source changes or new tests were warranted.
