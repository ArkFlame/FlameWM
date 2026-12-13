V21-DONE
# L255-hunt-terminal-render

## Ownership
May edit the terminal paint/render source under crates/flamewm-terminal/src/. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal dirty-row paint. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

### Route and source evidence

- Loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `no-adhoc-scripts`.
- Read `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, workspace `AGENTS.md`, and this unit.
- Read the complete `crates/flamewm-terminal/src/view.rs`; traced dirty-row consumption through `Screen::take_dirty_into` and `App::grid_frame`.
- Reference scan of `.vendor/**` found no useful terminal dirty-row rendering precedent; no reference code was adopted.

### Findings and changes

1. `view.rs:288–295, 385–388`: changing only cursor shape invalidated the full cache key and rebuilt every row. A 24-row grid with a visible cursor at row 12 switching from Block to Underline unnecessarily rebuilt all 24 rows. Cursor shape is tracked separately and only the cursor row is marked stale.
2. `ui.rs:223–228`: `Pool { rows: 1, runs: 0 }` with a nonempty row reached `fit` and underflowed at `slots - 1`. Projection now rejects a row pool with no run slots before it can reach `fit`.
3. `ui.rs:223–225`: dimensions such as `Pool { rows: usize::MAX, runs: 2 }` overflowed `rows * runs` before slot allocation. Projection now detects overflow and returns an error.

### Delivery

- Status: partial; all three source findings above have bounded fixes.
- Files changed:
  - `crates/flamewm-terminal/src/view.rs` — avoid full-grid rebuild on cursor-shape-only changes.
  - `crates/flamewm-terminal/src/ui.rs` — reject invalid/overflowing pool dimensions before allocation or fitting.
  - `docs/fusion/v21-units/L255-hunt-terminal-render.md` — record findings, limitations, and future acceptance observations.
- Blockers: source-only authorization forbids compilation, tests, app launches, and profiling; behavior is therefore unverified.
- Next worst source-backed problem: inspect malformed/very large run geometry before `fit` and `write_run`; this pass did not validate arbitrary externally constructed `Run` values.
- Future acceptance observations: on a populated grid, changing cursor shape rebuilds at most the cursor row and preserves pixel output; malformed zero-slot and overflowing pools return errors without panic or partial writes.
