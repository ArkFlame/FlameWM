V21-DONE
# L112-finder-index-idle

## Ownership
Sole writer: crates/flamewm-finder/src/index*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Finder index: rebuild only on directory mtime change, never on a timer while the finder is closed; background walk yields every 2 ms budget.

## Evidence

- Read current source: `crates/flamewm-finder/src/index.rs` (walk and cache),
  `crates/flamewm-finder/src/watch.rs` (inotify updates and overflow recovery), and
  `crates/flamewm-finder/src/lib.rs` (index worker lifecycle). The worker starts only
  when the finder window is opened; the watcher then blocks on inotify. No timer-driven
  index work runs while the finder is closed.
- `walk_entries` previously ran each directory-entry loop continuously until its walk
  deadline or entry cap. It now yields the worker thread after each 2 ms slice and
  checks the walk deadline again after yielding.
- Startup still performs a fresh bounded walk even when it loaded a cache. Persisted
  per-directory mtime validation and reusing an unchanged cached index require shared
  cache/watcher/worker integration outside this unit's ownership.
- Vendor search found no `.vendor` tree or matching reference source. No upstream
  behavior was used.
- Route skills loaded: `lean-code`, `flamewm-source-first`,
  `flamewm-rust-systems`, `flamewm-reference-mining`,
  `flamewm-semantic-modularization`, `no-adhoc-scripts`.

## Completion

- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-finder/src/index.rs`: cooperatively yield every 2 ms during the
    background walk while preserving its elapsed-time deadline.
  - `docs/fusion/v21-units/L112-finder-index-idle.md`: record evidence, outcome, and
    future acceptance observations.
- Blockers: cannot implement unchanged-cache reuse within `index*.rs` alone; it needs
  coordinated cache format, startup worker, and watcher changes.
- Next worst problems found: avoid a full startup walk when cached directory mtimes
  prove the indexed tree unchanged; preserve inotify coverage during cache validation.
- Future acceptance observations (not tests): measure worker scheduling fairness and
  verify the walk still stops at its deadline/entry/depth limits; on open, an unchanged
  directory tree should reuse the cached index, while changed, removed, or inaccessible
  directories must refresh safely and leave no watch gaps. No periodic index work while
  the finder is closed.
