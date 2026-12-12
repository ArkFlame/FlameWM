V21-DONE
# L75-terminal-backlog-scan

## Ownership
Sole writer: crates/flamewm-terminal/src/wake.rs and crates/flamewm-terminal/src/ui.rs. Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
L66 follow-ups: OutputBacklog::fill drains the whole channel per wake with a linear per-tab scan per event: index tabs by id (small map or vec by slot) so fill is O(events); UiCache::project_rows walks every pool row per dirty frame: walk only dirty rows from the screen damage list and skip rows whose handle and slot are unchanged.

## Handoff sections
9 (P01, P02)

## Evidence

- Workspace version read statically from `Cargo.toml`: `0.2.48`; `scripts/version` not executed.
- Routes loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`; see `.opencode/ROUTES.md`.
- Call path: `main.rs` owns one `OutputBacklog` and calls `drain_and_commit`; `fill` runs per wake, then `next_event` round-robins per-tab queues. `App::apply_session_event` resolves the session ID to a pane.
- `wake.rs`: added a `HashMap<id, slot>` so event insertion in `fill` no longer linearly searches existing tab queues. Queue removals update the shifted suffix, preserving round-robin slot validity.
- `ui.rs` not changed: `Screen::take_dirty_into` is consumed in `RunCache::update` (`view.rs`), then `App::frame` composes rows (`app/grid.rs`) and only passes the frame to `UiCache::project_rows`. No dirty-row list or screen damage authority reaches this projector in the owned paths. Adding a second dirty-state channel would need changes outside this unit's ownership and risks stale projections.
- Next source-confirmed problem: projection visits all `pool.rows` in `UiCache::project_rows`; future work should carry compositor row dirtiness across `App::frame`/`RunCache` to this projector with explicit full-invalidation behavior.
- Future acceptance observations (not performed): backlog round-robin order remains stable as queues drain/remove and new IDs arrive; large batches avoid per-event linear tab lookup. Terminal steady-state projection should touch only dirty rows and handle/slot-equal rows without changing visible output.
- Changed paths: `crates/flamewm-terminal/src/wake.rs` — indexed tab queues; this unit file — status, evidence, limitations and future observations.
- Blockers: dirty-row projection cannot be safely wired within the owned paths; no build, check, test, clippy, run, or benchmark was permitted or performed.
