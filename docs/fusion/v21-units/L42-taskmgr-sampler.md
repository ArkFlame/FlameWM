V21-DONE
# L42-taskmgr-sampler

## Ownership
flamewm-task-manager sampler/sample_gate/model (L29 edits app.rs; you own sample*.rs, model.rs).

## Mission
Off-thread bounded /proc reads, incremental CPU deltas keyed by PID+starttime, visible/detail-only expensive reads, backoff on permission errors, reuse buffers.

## Handoff sections
6 (T02,T04)

## Evidence

- Route: V21 handoff §6, T02/T04; loaded `lean-code`, `no-adhoc-scripts`,
  `flamewm-source-first`, `flamewm-rust-systems`, and
  `flamewm-semantic-modularization`.
- Source path: `model.rs` performs sampling on the existing sampler worker; stat-open
  permission failures previously caused every due read to retry immediately. Cache entries
  are retained by the existing `seen` lifecycle, so retry metadata can live in that cache
  without another owner, thread, or crate edge.
- Reference scan: `.vendor` contained no `libksysguard` reference matching this sampler
  mechanism; no vendor revision/license was used.

## Delivery

- Status: landed.
- `crates/flamewm-task-manager/src/model.rs` — back off `/proc/<pid>/stat` permission-denied
  retries exponentially from one sample to a maximum of 32, retain retry state in the existing
  per-PID cache, and reset it after a successful stat read.
- Blockers: source-only task forbids compilation and test execution; behavior remains unverified
  at runtime. No test was authored or run.
- Next worst source-confirmed problems: `Sampler::collect` allocates a fresh CPU-core vector and
  `Snapshot` process vector on every sample; inspect reuse opportunities without changing the
  visible sampling cadence.
- Future acceptance observations: with repeated permission-denied proc entries, observe bounded
  retries (1, 2, 4, 8, 16, then 32 sample intervals); after access is restored, observe resumption
  and valid PID-plus-starttime CPU deltas. Verify exited entries are eventually evicted and
  visible sampling cadence remains unchanged.
