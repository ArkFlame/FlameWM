V21-OPEN
# L193-terminal-pty-dirty

## Ownership
May edit crates/flamewm-terminal/src/** (not tabs.rs/pointer.rs hover code). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Terminal PTY read path: coalesce reads per frame, mark only changed rows dirty, skip repaint when output is identical; cite file:line.

## Evidence

- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`. The lane-10 terminal mission routes to source-first and Rust systems; performance proof is not claimed.
- `crates/flamewm-terminal/src/session.rs:172-183,208-211,272-303`: output wakes are paced to `FRAME` (16 ms); each event batches up to `BATCH_BYTES` (8 KiB), drains already-buffered PTY bytes, and applies queued-byte backpressure.
- `crates/flamewm-terminal/src/session.rs:103-117`: UI parses each batch into the existing screen; `consumed` and `recycle` at lines 119-132 release backpressure and reuse allocations.
- `crates/flamewm-terminal/src/screen.rs:35-42,82-94,190-233`: screen tracks dirty rows and wholesale changes; dirty rows are collected and cleared for the renderer.
- `crates/flamewm-terminal/src/screen.rs:587-605,639-668`: erase and character writes compare cell state before marking a row; identical output does not dirty it. `crates/flamewm-terminal/src/view.rs:245-282` consumes this damage and preserves unchanged row allocations.
- `crates/flamewm-terminal/src/wake.rs:128-177`: event dispatch bounds parsing, serves tabs fairly, preserves queued wakeups, and commits only when output changed the visible frame. `crates/flamewm-terminal/src/app.rs:458-473` feeds each output batch and requests repaint only for shown output or a changed title.
- No production edit: all three mission behaviors are already wired in current source. A new redundant PTY/session abstraction or second dirty tracker would duplicate active mechanisms. The attached detailed prompt was provided in the original user message and was treated as authoritative alongside the stated mission.
- Reference scan: `.vendor/**` is absent in the available file listing; no external precedent was used.

## Status

- `V21-OPEN` retained: no production code changed; the assigned behaviors are already wired in the inspected source.
- Files changed: `docs/fusion/v21-units/L193-terminal-pty-dirty.md` only (ledger update); no production source files.
- Blockers: none identified within the source-only scope.
- Next worst source-confirmed problem: none found in this bounded trace. Renderer invalidation/runtime behavior remains unverified and should be investigated only under an authorized scope.
- Future acceptance observations (not tests): confirm identical cell output leaves dirty rows empty and preserves cached row allocations; confirm PTY flood output remains lossless through bounded batches/backpressure and fair dispatch, with a trailing visible state committed. Nothing was compiled or tested.
