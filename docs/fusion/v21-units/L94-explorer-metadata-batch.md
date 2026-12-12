V21-OPEN
# L94-explorer-metadata-batch

## Ownership
Sole writer: crates/flamewm-explorer/src/app/metadata*.rs (create if absent) and crates/flamewm-explorer/src/lib.rs only for wiring. Re-read before each edit; land code, wire callers, never stop for permission or API discovery (read callers with rg). If a needed file is unowned by another unit you may edit it and record it.

## Mission
Explorer directory listing does stat per entry on the UI thread path? Find with rg 'metadata(' in crates/flamewm-explorer/src; move stat/mime to the existing worker or batch it (readdir DirEntry::metadata already cached on Linux), show names first and fill size/mtime when ready without re-sorting while the user scrolls.

## Evidence

- Current source already streams names from `fs::read_dir` in `crates/flamewm-explorer/src/lib.rs::list_directory_streamed_cancellable` using `file_type()` only, marks facts pending, and does not stat each row during enumeration.
- `crates/flamewm-explorer/src/workers.rs::scan_worker` sends initial listing batches before invoking `fill_entry_facts_cancellable`; lazy metadata is filled on the scan worker, prioritizes the visible row window, sends `Facts` in batches, and cancels when a newer scan arrives.
- `crates/flamewm-explorer/src/app/input.rs` applies facts only through generation/path-checked model methods. `crates/flamewm-explorer/src/app/navigation.rs::navigate` explicitly leaves path validation to the scan worker. No directory-listing metadata syscall was found on the UI path.
- No vendor precedent was consulted: the assigned behavior is already present in current production source, so no new mechanism was invented.

## Completion

- Status: partial (no production change; the assigned optimization is already implemented in current source).
- Files changed:
  - `docs/fusion/v21-units/L94-explorer-metadata-batch.md` — records source evidence, blocker, and future acceptance observations.
- Blockers: no source-confirmed metadata-on-UI-thread defect remains to fix within this unit. Avoided speculative changes to the existing listing/fact pipeline.
- Next worst problems found: fact filling uses one filesystem metadata lookup per row by design; symlink rows may also resolve target directory status. No evidence established that batching those syscalls would improve correctness or cost without delaying visible names.
- Future acceptance observations (not tests): initial names remain visible before metadata completion; metadata work and cancellation remain on the scan worker; late facts for stale generations or paths are discarded; row order does not churn for size/mtime updates while scrolling.

## Source-only follow-up

- Status: partial; no production change. The assigned directory-listing UI-thread metadata defect is absent in the current source, and source inspection does not establish a safe or beneficial replacement for the worker's per-row `symlink_metadata` calls.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts` loaded. Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `.agents/PROTOCOL.md`, `scripts/version` (read only; not executed because it invokes Python), and this unit file.
- Current data flow confirmed: `list_directory_streamed_cancellable` in `crates/flamewm-explorer/src/lib.rs` reads names and `file_type()` on the enumerating worker, marks rows pending, and emits batches. `scan_worker` in `crates/flamewm-explorer/src/workers.rs` sends initial sorted batches before visible-first fact filling; `app/input.rs` accepts `Facts` only through the model's generation/path-checked `apply_facts` flow. Facts are therefore not statted on the UI listing path.
- Next worst source-confirmed problem: none established within this unit's scope. `fill_entry_facts` performs one `symlink_metadata` per pending row in the scan worker; replacing or batching that operation needs demonstrated filesystem/API semantics and benefit, neither established by this source-only pass. Keep this as an investigation candidate, not a claimed defect.
- Future acceptance observations (not tests): first-batch names appear before non-visible facts finish; visible rows are prioritized and re-targeted as scrolling changes; fact results from stale generations/paths do not affect the current listing; size/mtime completion does not reorder the name-sorted list; metadata work remains off the UI thread.
- Constraints honored: no `.vendor` precedent was needed because no mechanism was changed; no tests were written or run; no build, check, app, session, profiling, install, or Git command was run. Nothing was compiled or tested.
