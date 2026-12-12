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
- `crates/flamewm-terminal/src/screen.rs:587-605,637-666`: erase and character writes compare cell state before marking a row; identical text does not dirty it. `crates/flamewm-terminal/src/view.rs:245-282` consumes this damage and preserves unchanged row allocations; `crates/flamewm-terminal/src/app/grid.rs:284-295` projects those cached rows.
- No production edit: all three mission behaviors are already wired in current source. A new redundant PTY/session abstraction or second dirty tracker would duplicate active mechanisms. The attached detailed prompt was provided in the original user message and was treated as authoritative alongside the stated mission.
- Reference scan: `.vendor/**` is absent in the available file listing; no external precedent was used.

## Status

- `V21-OPEN` retained: no useful production code landed in this pass.
- Files changed: this unit ledger only.
- Blockers: none identified.
- Next worst problems: none established by this bounded source trace; inspect renderer invalidation/runtime behavior only in a separately authorized scope.
- Future acceptance observations: verify with an authorized scoped check that same-cell output leaves dirty rows empty, and PTY flood output remains lossless while dispatch observes the documented batching/backpressure behavior. Nothing was compiled or tested in this pass.
