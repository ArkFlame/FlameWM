V21-DONE
# L65-finder-incremental

## Ownership
flamewm-finder/src/{search.rs,index.rs,state.rs,input.rs}

## Mission
Incremental search: narrow previous result set when the query extends, generation cancel on each key, visible-first projection, no full index scan per keystroke.

## Handoff sections
9 (E05)

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`; workspace version `0.2.48`.
- Active path: `crates/flamewm-finder/src/state.rs::rerank` already retains all matches per index revision and uses `search::narrows` to reuse that pool; `paint.rs` projects the fixed visible row slots.
- Reference search: no applicable incremental finder implementation was found in the inspected `.vendor` corpus; no vendor code was used.
- Fix: `search::narrows` now recognizes a term that extends a previous term, so incremental typing narrows the candidate pool instead of rescanning the full index. One- and two-character terms are excluded when extended to fuzzy-match length because that can add matches not present in their prior pool.
- Regression coverage added in `search.rs` for word-prefix extension and the short-to-fuzzy boundary; existing pool/full-scan equivalence coverage exercises query sequences.

## Status

Useful production fix landed. Ranking remains synchronous; no asynchronous search generation exists to cancel per key, so no worker/event contract was invented.

## Files

- `crates/flamewm-finder/src/search.rs` — recognize safe extending-term narrowing and cover its boundaries.
- `docs/fusion/v21-units/L65-finder-incremental.md` — record status and evidence.

## Blockers

- None for the synchronous incremental narrowing fix.

## Next issues

- Revisit async generation cancellation only if ranking is moved off the UI thread; then define worker ownership, cancellation, stale-result fencing and delivery through the existing event path.

## Future acceptance observations

- Compare incremental results against a full scan for typed prefixes, including fuzzy-length transitions, added terms, filter edits, index revisions and deletions.
- Confirm by runtime evidence that key handling stays responsive on a maximum-sized index; no test, build or runtime check was run in this source-only task.
