V21-DONE
# L53-explorer-incremental

## Ownership
flamewm-explorer/**, flamewm-finder/** (L28 owns marquee/viewport files; you own metadata/watch/thumbs/filter/sort).

## Mission
Incremental metadata, cached filter/sort keyed by revision, cancellation, visible-first loading, no blocking stat in paint. Land code.

## Handoff sections
9 (E03, E04, E05)

## Evidence

- Route: FlameWM source-first, semantic modularization, and Rust systems; lean-code coding pass. No external package or crate edge added.
- Current source: `crates/flamewm-explorer/src/lib.rs` (`Entry::directory`, `Tab::apply_facts`, `Explorer::apply_facts`), `src/workers.rs` (lazy metadata batches), and `src/app/input.rs` (facts result dispatch). Worker facts can resolve a readdir symlink from file-like to directory-like after the name-sorted listing is already visible.
- Change: facts application now reports whether directory classification changed. The generation/path-validated Explorer dispatcher re-sorts only in that case, using the active column order passed by the UI. This restores the folder-first invariant without scanning or sorting the full listing for ordinary size/time/metadata updates; moved rows still resolve by path.
- Reference-first check: no `.vendor` files were present through the permitted file listing, so no vendor precedent was available or used.
- Architecture: read `docs/ARCHITECTURE.md` and `docs/ARCHITECTURE_EXCEPTIONS.toml`; the change stays within the existing Explorer owner and adds no dependency edge.
- Checks: source-only review of the changed definitions and call site; no formatter, compiler, test, runtime, or architecture guard was run, as forbidden by the brief.

## Delivery

- Status: partial (useful code landed; broader metadata/watch/thumb/filter/Finder scan remains).
- Files changed:
  - `crates/flamewm-explorer/src/lib.rs` — detect directory-kind changes while applying worker facts and re-sort through the validated listing entry point.
  - `crates/flamewm-explorer/src/app/input.rs` — pass the active sort order when applying asynchronous facts.
  - `docs/fusion/v21-units/L53-explorer-incremental.md` — record evidence, limits, and handoff observations.
- Blockers: source-only task forbids compilation, tests, runtime checks, git, and formatter execution.
- Next worst source-confirmed problems: wider audit of Finder walk/search invalidation and Explorer watch/cache incremental costs; no concrete additional defect confirmed in this pass.
- Future acceptance observations (not tests): a symlink-to-directory whose metadata arrives after the initial name listing should enter the folder-first group in the current sort order; later metadata batches must still land on the correct path after that reorder; ordinary metadata updates must not trigger sorting.
