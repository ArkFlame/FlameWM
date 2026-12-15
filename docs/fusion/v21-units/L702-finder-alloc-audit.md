V21-OPEN
# L702 finder per-keystroke allocation audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: same audit for the query->results path (rg 'to_lowercase|collect::<Vec' crates/flamewm-finder/src); fix the single hottest per-keystroke allocation without changing ranking or ordering.

## Completion record

- Status: partial; no production defect was established, so this unit remains `V21-OPEN`.
- Files changed: none in production; this unit file records the audit outcome.
- Blockers: source-only inspection cannot establish allocation cost empirically; builds, tests, profiling, and runtime checks are prohibited.
- Functions read: `Query::parse` (query token allocations), `rank_pool` (ranking allocations and candidate scanning), `App::rerank` (keystroke path and reuse of prior matches), `palette::mode` (query mode selection), `palette::matches_all` (label lowercase allocation), `rank_apps` (per-query app ranking), and `actions_matching` (per-query action matching).
- Finding: file ranking caches lowercase paths in `Entry` and narrows subsequent queries through prior match results. Other inspected lowercasing is in command/action/app filtering; without measured hot-path evidence, changing its semantics or adding cache state would be speculative.
- Next worst source-confirmed problem: none established within the audited query-to-results path; revisit command/action/app filtering only with direct call-frequency or allocation evidence.
- Future acceptance observations: compare allocations and ranking latency during repeated query edits, including file-mode narrowing and command/action/app filtering; confirm ranking, ordering, and visible result cadence remain unchanged.
