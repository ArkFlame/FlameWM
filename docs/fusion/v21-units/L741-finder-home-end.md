V21-OPEN
# L741 finder page keys parity in results

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT remove or rebind any existing key (F6, Tab, etc.), change struct constructors of shared structs, rewrite tested comparators/ordering, delete/reorder routing/caches, change constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; terminal modified F-keys must still reach the child; no key-release handlers; no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: verify Home/End jump to first/last result in the results list (Command::First/Last exist at keys.rs:41-42) and handlers exist for non-overlay mode; add only if missing.

## Evidence

- Workspace version: `Cargo.toml:5-8` is `0.2.48`, Rust 2024, MSRV 1.89. The `scripts/version` helper was read but not run because it invokes Python, which is prohibited.
- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded; these are the mapped FlameWM source and Rust routes.
- `crates/flamewm-finder/src/keys.rs:52-57,67-91` maps Home and End to `First` and `Last`.
- `crates/flamewm-finder/src/input.rs:20-23,24-62,121-141` accepts those commands outside overlays and has non-overlay handlers selecting index zero and `usize::MAX`; preview overlay has separate text scrolling handlers.
- `crates/flamewm-finder/src/state.rs:374-388` clamps selection to result count and updates the visible window; empty results safely select zero. `state.rs:391-394` uses the same selection path for stepping.
- Existing key dispatch is `Finder::key`; `input.rs:174` paints after command handling. No behavior gap found. `.vendor` search found no relevant Finder Home/End precedent.

## Status

- Status: partial (verification mission complete; no production code change needed).
- Files changed: none (this unit record only).
- Blockers: none. No source defect found.
- Next worst problems found: none established by this bounded Home/End review.
- Future acceptance observations: verify Home and End select first/last results in list and tile views; verify empty results and result-count changes; ensure preview Home/End continue scrolling preview text.
- Checks: read-only source inspection only; no build or tests run, as required.
