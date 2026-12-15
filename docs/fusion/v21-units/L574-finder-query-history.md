V21-DONE
# L574 finder recent queries

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths (hover, nth, paint); do not make error handling stricter or change which item is shown first; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: if Up in an empty query recalls the previous submitted query (history) is unbound, implement with an in-memory bounded Vec<String> (8) updated on Enter-open; consumer in input.rs Up handling only when query is empty and not navigating.

## Evidence before edit
- `crates/flamewm-finder/src/input.rs:78-84`: Up unconditionally sets `navigating = true` and moves result selection; no empty-query history branch.
- `crates/flamewm-finder/src/state.rs:241-249`: `set_query` updates only the current query and refreshes results.
- `crates/flamewm-finder/src/state.rs:508-519`: Enter activation has no history recording before selected-item handling.
- `crates/flamewm-finder/src/lib.rs:164-184`: `Finder` contains query/navigation state but no history storage.
- Local `.vendor/**/*finder*` search returned no matching reference files; no upstream implementation was used.

## Route evidence
- Loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`.
- Workspace route: source-first; Rust state/event ownership; coding task.
- Workspace version command was inspected but not run because it invokes Python, prohibited by the task.

## Completion
- Status: landed (source-only, unverified).
- Files changed:
  - `crates/flamewm-finder/src/lib.rs` — added session-local query history state.
  - `crates/flamewm-finder/src/state.rs` — initialized and bounded query history to eight entries; added query recording.
  - `crates/flamewm-finder/src/input.rs` — record query on Enter-open and recall latest history on Up from an empty, non-navigating query.
  - `docs/fusion/v21-units/L574-finder-query-history.md` — recorded source evidence, route, status and deferred acceptance.
- Blockers: none for implementation; compilation and runtime behavior remain unverified by order.
- Next worst source-confirmed problem found: none within the bounded call-path review.
- Future acceptance observations: submit more than eight nonempty queries and confirm only the eight latest remain; Enter-open a query, clear the box, press Up and confirm exact query recall without disrupting normal Up navigation for nonempty queries or while already navigating.
- Review: initialized all added state in `Finder::new`; history updates only on the Enter `Command::Open` path; existing sheet-open dispatch and standard navigation fallbacks remain intact.
- Checks: source inspection only. Nothing was compiled or tested.
