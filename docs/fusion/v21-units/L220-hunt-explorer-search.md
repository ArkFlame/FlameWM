V21-DONE
# L220-hunt-explorer-search

## Ownership
May edit crates/flamewm-explorer/src/app/search.rs and search.rs worker. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer search (cancel, stale batches, symlink loops, unicode case). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`, and `lean-code`; workspace route maps all FlameWM work to source-first, Rust changes to rust-systems, and vendor research to reference-mining. Read root `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `Cargo.toml`, this unit, and the complete `crates/flamewm-explorer/src/search.rs`. The requested `src/app/search.rs` does not exist; the live worker is `src/search.rs`.

Status (pass 1): partial.

Blocker (pass 1, resolved in pass 2): the three-defect acceptance threshold is not source-confirmed. The walker checks `file_type().is_dir()` before queuing child paths at lines 247–280, excluding symlink entries; query matching has explicit Unicode lowercasing and regression coverage at lines 41–69, 106–115, and tests at 512–518; cancellation invalidates old worker IDs and `poll` filters stale events at lines 454–473. The plausible edge cases (buffered hits delivered after cancellation and stale `root` on worker-channel failure) do not establish three definite incorrect behaviors under the public contract. No code was changed. A targeted isolated late-cancellation/channel-disconnect contract review is the smallest next step.

Reference mining: searched `.vendor/**` for applicable explorer-search behavior; hits were Cosmic settings symlink-watcher comments and Cosmic viewer symlink tests, not the active parallel-search/cancellation contract. No vendor precedent was used; no revision/license attribution applies.

Files changed: this unit evidence only; no source changes.

Checks: none, as required by the source-only handoff; no compilation or testing.

Future acceptance observations: cancellation after at least one buffered batch yields no applied results from a cancelled job; a replacement search never applies an earlier job's batch or `Done`; a directory-entry symlink back to an ancestor is not traversed; Unicode exact/prefix/substring queries agree under the documented matching rule.

## Pass 2

Status: landed (source-only; four source-confirmed defects fixed, nothing compiled or tested).

Files changed:
- `crates/flamewm-explorer/src/search.rs`: one matching rule for Unicode and for the query cap, a truthful folder kind for matched symlinks, and drop-cancellation for the search worker.

Defects fixed (file:line is current source):
1. `ci_contains` (search.rs:116-129): the non-ASCII path used `str::to_lowercase`, which is context-sensitive (Greek final sigma), while `ci_eq`/`ci_starts_with` fold with `char::to_lowercase`. Failing input: `rank_match("οσ", "ΟΣ")` returned `Some(0)` (exact) but `name_matches("ΟΣ", "οσ")` was false, so the walker dropped an exact match. Both sides now fold with `lower_chars`; the ASCII fast path is unchanged.
2. Query cap (search.rs:106-114, call sites 74, 135, 177, 197): `walk` truncated the query to `MAX_QUERY_CHARS` while `rank_match`, `name_matches` and `extends_query` used the full query. Failing input: a 257-char query `"a"*256 + "b"` against a name `"a"*256 + "c"` streamed a hit that the ranker and the incremental-retain filter then treated as a non-match. One `bounded_query` helper now applies the same prefix everywhere (and the walk no longer allocates the query `String`).
3. Symlink hit kind (search.rs:280-293): a matched symlink to a folder reported `directory=false`, so the search row used the file icon/size path even though the lister sets `directory = path.is_dir()` for symlinks (`crates/flamewm-explorer/src/lib.rs:185`). The hit now reports the target kind; traversal and `subdirs` stay keyed to the non-following `file_type`, so links are still never traversed.
4. Worker drop (search.rs:497-503): `SearchWorker` had no `Drop`, so dropping it left the detached `explorer-search` thread walking the tree: the job gate lived only in `SearchJob`, failed sink sends were ignored, and `jobs_rx.recv` is reached only after the walk returns. `Drop` now cancels the current gate, matching the documented `ScanOwner` contract in `scan_gate.rs:81-82`.

Blockers: none for source work. Runtime acceptance needs an authorized build/test phase.

Next worst problems found (not fixed, unproven or latency-only):
- `poll` clears `wake_pending` with `Ordering::Relaxed` (search.rs:486) while `wake_once` flips it with a relaxed swap (search.rs:391); the equivalent UI tick flag uses `AcqRel`/`Release` (`workers.rs:127-131`, `main.rs:636-639`). A batch sent between the clear and the drain can observe the stale `true` and skip its wake, leaving results until an unrelated tick. A stronger protocol needs proof before changing.
- A walker's partial batch (fewer than `BATCH` hits) is flushed only when the thread exits (search.rs:312-314), so sparse hits can wait for the whole walk to finish.
- A panic in the `wake` closure unwinds a walker while `Queue::active` is incremented, so the remaining walkers wait forever on the condvar.
- Matching is lowercase-based, not full Unicode case folding: a query containing final sigma "ος" still does not match "ΟΣ" (both matchers now agree, but neither normalizes ς to σ).

Reference mining (pass 2): checked `.vendor/cosmic-epoch/cosmic-files/src/tab.rs` (`SearchContext`: result mpsc plus a `ready` flag, one-shot search, no parallel walker or cancel gate). No applicable precedent, nothing copied, no attribution needed. The local lister convention at `lib.rs:185` was the precedent for defect 3.

Checks: none, as required by the source-only handoff; no compilation, formatting or testing was run. Route evidence: pass 1 loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts` and `lean-code`; pass 2 re-loaded `flamewm-source-first`, `flamewm-rust-systems` and `lean-code` and stayed inside `search.rs`.

Future acceptance observations: `name_matches` and `rank_match(...).is_some()` agree for final-sigma names ("ΟΣ"/"οσ") and for queries longer than `MAX_QUERY_CHARS`; a matched symlink to a folder shows as a folder but a symlink back to an ancestor is still never queued; dropping the search worker mid-walk stops filesystem reads for that job.
