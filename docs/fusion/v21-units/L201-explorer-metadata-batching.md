V21-DONE
# L201-explorer-metadata-batching

## Ownership
May edit crates/flamewm-explorer/src/lib.rs metadata fill and app/navigation.rs (re-read; recently changed). Edit only.

## Mission
Explorer metadata fill: process visible rows first, then the remainder; cancel the pending fill when the directory changes; cite file:line of each edit.

## Evidence
- `crates/flamewm-explorer/src/lib.rs:193-214`: metadata batches re-read the visible range, fill visible pending rows first, then traverse the remainder; `cancelled` is checked before each batch and `emit` can stop the fill.
- `crates/flamewm-explorer/src/workers.rs:212-215, 249-255`: scan worker supplies a newer-job cancellation check while filling and emits visible-first `Facts` batches.
- `crates/flamewm-explorer/src/app/navigation.rs:159-169, 232-270`: listing/navigation advances the generation and queues a new scan; the scan worker consumes that queued job as cancellation, while generation/path checks fence late results.
- `crates/flamewm-explorer/src/app/input.rs:541-544`: only current model generation/path accepts metadata results.

## Status
- Production behavior was already implemented in the assigned source; no production source edits were necessary. Evidence update only.
- Changed path: `docs/fusion/v21-units/L201-explorer-metadata-batching.md:1, 11-17`.
- Blockers: none for the requested behavior.
- Next worst problems: none identified in the scoped paths.
- Future acceptance observations: retain visible-window retargeting and stale-generation rejection if the fill worker or navigation lifecycle changes.
- Verification: intentionally not run under the source-only brief; nothing compiled or tested.
