# j07-ignored-tests
STATUS: PARTIAL

rg #[ignore] in crates/; for each, fix, or delete if superseded; report counts before and after.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result
STARTED
Before: 5 `#[ignore]` attributes in `crates/`. All five are timing diagnostics/benchmarks; none is a correctness test or superseded behavior. No production changes are warranted, so count after remains 5.

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-render-core/tests/layout_bench.rs:51` | Relayout diagnostic benchmark | None; intentional opt-in benchmark | UNBUILT |
| `crates/flamewm-render-core/src/soft.rs:239` | LUT blend A/B timing | None; correctness covered by adjacent active bit-identical test | UNBUILT |
| `crates/flamewm-render-core/src/pixels.rs:988` | Kernel timing benchmark | None; intentional opt-in benchmark | UNBUILT |
| `crates/flamewm-render-core/src/pixels.rs:1176` | Backdrop loop A/B timing | None; intentional opt-in benchmark | UNBUILT |
| `crates/flamewm-render-core/src/layout_tests.rs:359` | Layout timing diagnostic | None; intentional opt-in benchmark | UNBUILT |

Precedent: `.vendor/vela-main/docs/scene-diff-benchmark.md:3-5,25-31` keeps performance measurement in a standalone benchmark with a separate reproduction procedure; choice: retain opt-in timing diagnostics rather than treating them as correctness tests. No tests or production code changed. Verification commands prohibited by assignment; no build/test run.

PARTIAL: audit complete; no justified edits. Counts 5 before and 5 after. Risks: executable verification not performed.
