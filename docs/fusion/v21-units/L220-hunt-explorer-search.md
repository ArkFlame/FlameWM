V21-OPEN
# L220-hunt-explorer-search

## Ownership
May edit crates/flamewm-explorer/src/app/search.rs and search.rs worker. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer search (cancel, stale batches, symlink loops, unicode case). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`, and `lean-code`; workspace route maps all FlameWM work to source-first, Rust changes to rust-systems, and vendor research to reference-mining. Read root `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `Cargo.toml`, this unit, and the complete `crates/flamewm-explorer/src/search.rs`. The requested `src/app/search.rs` does not exist; the live worker is `src/search.rs`.

Status: partial.

Blocker: the three-defect acceptance threshold is not source-confirmed. The walker checks `file_type().is_dir()` before queuing child paths at lines 247–280, excluding symlink entries; query matching has explicit Unicode lowercasing and regression coverage at lines 41–69, 106–115, and tests at 512–518; cancellation invalidates old worker IDs and `poll` filters stale events at lines 454–473. The plausible edge cases (buffered hits delivered after cancellation and stale `root` on worker-channel failure) do not establish three definite incorrect behaviors under the public contract. No code was changed. A targeted isolated late-cancellation/channel-disconnect contract review is the smallest next step.

Reference mining: searched `.vendor/**` for applicable explorer-search behavior; hits were Cosmic settings symlink-watcher comments and Cosmic viewer symlink tests, not the active parallel-search/cancellation contract. No vendor precedent was used; no revision/license attribution applies.

Files changed: this unit evidence only; no source changes.

Checks: none, as required by the source-only handoff; no compilation or testing.

Future acceptance observations: cancellation after at least one buffered batch yields no applied results from a cancelled job; a replacement search never applies an earlier job's batch or `Done`; a directory-entry symlink back to an ancestor is not traversed; Unicode exact/prefix/substring queries agree under the documented matching rule.
