V21-DONE
# L259-hunt-shell-dock

## Ownership
May edit crates/flamewm-shell/src/app/dock.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in dock slot/hover/label paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: all FlameWM work → `flamewm-source-first`; Rust change → `flamewm-rust-systems`; owner boundary → `flamewm-semantic-modularization`; cost concern → `flamewm-performance-proof`. All four skills loaded.
- Read `AGENTS.md`, V21-HANDOFF sections 3–12, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, this unit, `Cargo.toml` (version 0.2.48, edition 2024, MSRV 1.89), the dock source in bounded reads (entire 1,974-line file), `runtime.rs`, `runtime/state.rs`, `dock.rs`, and relevant `ARCHITECTURE_EXCEPTIONS.toml` entries. No dependency or architecture edge changed.
- Defect 1, `app/dock.rs:733–760`: when the dock document projection failed, the error was logged but execution still published `dock_last` and the layout cache. Any later idle tick then treated the failed state as current and did not retry. The input is a transient `with_document`/projection failure during a changed dock projection. Now clear both cached publication markers and return, allowing a later pass to retry.
- Defect 2, `app/dock.rs:762–773`: a failed dock redraw was ignored before `dock_last` was published, so unchanged inputs could suppress the redraw retry. The input is a redraw failure after a successful document write. Now log, invalidate publication/layout cache, and return.
- Defect 3, `app/dock.rs:819–829, 862–894`: hiding a stale label used `take()` before ignoring hide failure, and showing a changed label cached its name/position despite failures in hide, placement, text projection, show, or redraw. A transient surface error could leave a stale or missing popup permanently considered current. Now retain shown state if hide fails, check each operation before marking the label current, and log failures.
- Previously landed defect: `route_dock_reveal` refreshed Trash for every inside hover; refresh now occurs only on entering the reveal strip (`app/dock.rs:1106–1112`), avoiding repeated directory reads on pointer motion.
- `.vendor` dock search found no useful implementation precedent; no source was adopted, so no revision/license provenance is claimed.
- No compilation, tests, test authoring, runtime, profiling, scripts, Python, or Git were run. Static source review only.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-shell/src/app/dock.rs` — retry failed dock projection/redraw and label surface operations instead of caching stale state; preserve reveal-entry-only Trash refresh.
  - `docs/fusion/v21-units/L259-hunt-shell-dock.md` — record route, defects, constraints, and future acceptance observations.
- Blockers: compilation, tests, and runtime validation are expressly prohibited by the brief.
- Next worst problems: `place_dock` ignores errors from move/resize, mapping, and strut updates while advancing cached placement/mapping/strut state; trace each operation's failure semantics and make retry state transactional.
- Future acceptance observations (not tests): injected document, redraw, label hide/place/text/show/redraw failures should be retried on a later pass and never suppress a needed update; label hide failures should not discard the known-visible state; reveal motion should avoid repeated Trash directory checks; successful pointer hover, dock reveal, labels, drag, and menu behavior should retain current cadence and visible behavior.
