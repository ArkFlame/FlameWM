V21-OPEN
# L93-terminal-uicache-dirty-rows

## Ownership
Sole writer: crates/flamewm-terminal/src/ui.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery (read callers with rg). If a needed file is unowned by another unit you may edit it and record it.

## Mission
UiCache::project_rows walks every pool row per dirty frame. Read how the screen damage list reaches ui.rs (rg dirty|damage in crates/flamewm-terminal/src) and make project_rows visit only dirty rows, skipping rows whose handle and slot are unchanged; full walk only on resize/scroll/theme change.

## Evidence

- `Screen::take_dirty_into` in `crates/flamewm-terminal/src/screen.rs` returns changed live row indices; `RunCache::update` in `crates/flamewm-terminal/src/view.rs` consumes them and preserves unchanged row `Arc`s. `App::grid_frame` in `crates/flamewm-terminal/src/app/grid.rs` composes/reuses output rows.
- `App::project` in `crates/flamewm-terminal/src/ui.rs` now selects only changed output rows by handle/content comparison and calls the dirty-row projector; layout, pool, slot, and font invalidation conservatively force a full projection. `project_row` retains per-slot comparisons and hides unused slots, including rows becoming empty.
- No terminal-specific source precedent was found under `.vendor`; no vendor code was used.

## Completion

- Status: implementation landed; verification excluded by the handoff.
- Files changed:
  - `crates/flamewm-terminal/src/ui.rs` — projects only changed output rows, with full invalidation fallback and existing slot-level writes.
  - `docs/fusion/v21-units/L93-terminal-uicache-dirty-rows.md` — records source and reference evidence.
- Checks: not run, per handoff.
