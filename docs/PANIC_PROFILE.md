# Panic-prone source profile

`bash scripts/measure-panic-profile source` counts lexical `unwrap(`, `expect(`, `panic!`, `unreachable!`, `todo!` in production code under `crates/*/src`. It skips `tests.rs`, `tests/`, `*_tests.rs`, `tests_*.rs`, `test_*.rs`, comment lines, and everything after the first `#[cfg(test)]` in a file.

Round 15 correction: the first version only skipped whole files containing `#[cfg(test)]`, which reported 633 hits (flamewm-platform 175). Nearly all were test code (e.g. `services/display/tests_five.rs`). Corrected total: **60**; the remaining hits are test-fixture helpers (e.g. `flamewm-settings/src/ui_contract.rs`) plus a few constants. Wave 22 workers confirmed this by classifying hits per file. Conclusion: the runtime unwrap/expect axis is clean; do not spend more waves on it. Counts are lexical candidates, not proven reachable panics.
