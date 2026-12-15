V21-OPEN
# L785 finder index debounce

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, caches, constants, existing key semantics; no per-item scans in hot paths; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: query to search dispatch: if every keystroke spawns a search without cancelling or coalescing the previous, coalesce using an existing generation counter if present; else record.

## Evidence

- Workspace version is `0.2.48` (`Cargo.toml:6`; `scripts/version` itself invokes Python, so it was not run).
- `crates/flamewm-finder/src/state.rs:242-250`: `set_query` ignores identical text, then calls `refresh`.
- `crates/flamewm-finder/src/state.rs:70-77`: `refresh` calls `rerank`.
- `crates/flamewm-finder/src/state.rs:79-128`: `rerank` synchronously invokes `search::rank_pool` for file mode, with existing same-query/index/time result reuse and narrowing-match reuse.
- `crates/flamewm-finder/src/search.rs:254-...`: `rank_pool` is a synchronous ranking function; source search found no query-dispatch worker, spawned search, cancellation token, or query generation counter. `lib.rs:164-179` stores query/ranking cache state, not outstanding work generations.
- Input callers inspected in `input.rs` and `state.rs`: keystrokes and query-changing actions route through `set_query`; there is no independent asynchronous search dispatch to cancel or coalesce. The work is synchronous, so adding debounce/cancellation would change the UI execution model and is not justified by this mission.
- Routed skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`; general coding constraints loaded: `lean-code`, `no-adhoc-scripts`. No `.vendor` reference was needed because the active call path directly answers whether searches are spawned.
- No production defect matching the requested spawned-search/coalescing condition was found. No source edit was made.

## Status

Status: partial (source review complete; no useful production change was justified).

Files changed:
- `docs/fusion/v21-units/L785-finder-query-coalesce.md` — records live call-path evidence and the unmet condition.

Blockers: none; the assigned coalescing condition does not exist in the current synchronous search path.

Next worst problems found: per-keystroke ranking is synchronous (`state.rs:80-105`) and may still impose UI-thread work; investigate only with source/runtime evidence and a separate contract that preserves visible responsiveness.

Future acceptance observations (not tests): rapid query edits produce only the intended current results; any future asynchronous dispatch cancels or generation-fences stale work and applies the latest query result without losing visible updates.
