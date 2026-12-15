V21-DONE
# L452 sampler cpu vector reuse

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager Sampler::collect allocates a fresh per-core CPU vector every tick. Keep a reusable Vec on the Sampler (clear + refill, same output values) and hand snapshots a clone only where an owner needs one. Check every caller that moves the vec out; do not change what the snapshot exposes.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Evidence: `crates/flamewm-task-manager/src/model.rs` `Sampler::collect` now clears/refills a sampler-owned per-core percentage buffer and clones it into each independently owned `Snapshot`. `app.rs` reads the snapshot vector; `lib.rs` transfers each snapshot through the worker channel. No caller moves `Snapshot::cores` out of a live sampler.
- Files changed:
  - `crates/flamewm-task-manager/src/model.rs` — reuse the per-core CPU percentage allocation across samples.
  - `docs/fusion/v21-units/L452-sampler-cpu-vec-reuse.md` — record completion, evidence, and deferred acceptance.
- Blockers: compilation and runtime behavior are unverified by instruction.
- Next worst source-confirmed problems found: none investigated outside this narrow sampler hot path.
- Future acceptance observations: repeated visible samples retain the sampler buffer capacity while snapshot core values and ordering match `/proc/stat` core ordering; snapshots remain independently owned across channel delivery.
