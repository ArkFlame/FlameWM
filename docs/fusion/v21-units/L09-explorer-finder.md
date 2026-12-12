V21-DONE
# L09-explorer-finder

## Ownership
crates/flamewm-explorer/**, crates/flamewm-finder/**.

## Mission
Reuse the proven desktop marquee exact old/new selection diff for Explorer content with clipping and scroll modifiers; virtualized row/grid projection; incremental identity-safe watch diffs; bounded off-thread stat/thumbnail I/O with cancellation; Finder incremental search with generation cancel. Preserve DnD and no-clobber semantics.

## Handoff sections
9, 11 (E01-E05)

## Evidence

- Route: FlameWM source-first, Rust systems, semantic modularization, reference mining; lean-code and no-adhoc-scripts.
- Current source: `crates/flamewm-finder/src/state.rs` calls `search::rank_pool` during rerank; `search.rs` parses `in:` scopes and checks path boundaries in `passes_filters`.
- Root cause: trimming all trailing slashes converted `in:/` to an empty filter, and the path-boundary check rejected `/` as a parent of absolute paths.
- Useful landed code: preserve a slash-only scope as `/`; treat it as matching absolute paths. No API or crate edge changed.
- Reference: no `.vendor` precedent needed; this correction follows the active Finder's absolute-path scope contract.
- Status: partial. Explorer ownership path `crates/flamewm-explorer/**` is absent in the checkout; no Explorer work could be grounded in live source. Finder search remains synchronous; no evidence-led conversion to async/generation cancellation was identified in this bounded slice.
- Files changed:
  - `crates/flamewm-finder/src/search.rs` — preserve root scope and allow matching its absolute descendants.
  - `docs/fusion/v21-units/L09-explorer-finder.md` — record route, source evidence, blocker, and future observations.
- Blockers: Explorer crate is absent; no source-only route to implementing its selection/viewport/watch/I/O mission. Architecture exceptions were not inspected because the file exceeded the permitted single-read budget and the only suggested alternate (`ctx_execute`) is explicitly forbidden.
- Next worst problems found: inspect Finder's worker/search lifecycle for stale-generation and cancellation behavior once a focused source window is available; inspect or restore the missing Explorer crate before attempting E01-E04.
- Future acceptance observations (not tests): `in:/` and `in:~` with home `/` show the absolute-root scope; `in:/home/name` excludes `/home/name-old`; Finder results remain consistent while the index changes and obsolete search work cannot publish.
- Verification: source-only static review of the changed parser and filter; no build, test, runtime, or formatter command was run.
