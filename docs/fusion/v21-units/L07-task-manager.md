V21-DONE
# L07-task-manager

## Ownership
crates/flamewm-task-manager/**.

## Mission
Bounded process table: fixed header, visible-range virtualization with overscan, real scroll extent/thumb/keyboard/wheel, stable PID+starttime selection, numeric stable sort, cached normalized filter, compact tabular columns, shared bounded sampler with visibility gates, safe actions re-resolving identity. Do not widen scheduler UI beyond real status.

## Handoff sections
6, 11 (T01-T06)

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems`; Rust systems is required by `.opencode/ROUTES.md`.
- Current source reviewed: `crates/flamewm-task-manager/src/app.rs`, `model.rs`, `ui_state.rs`,
  `sort.rs`, `sample_gate.rs`, `lib.rs`, `graph.rs`, and `ui/task-manager/task-manager.html`/`.css`.
- Source finding: the table already reuses a bounded set of 40 row nodes and handles wheel scrolling,
  but keyboard navigation omitted Home/End, and sorting reset the viewport to row zero even when a
  selected PID/start-time remained valid elsewhere in the ordered results.
- Reference search: no `.vendor/**` files were present in the available workspace; no upstream
  precedent was used.
- Constraints: the handoff and task brief prohibit compilation, tests, execution, profiling, and
  Git. No tests were written or run.

## Status

Partial: landed Home/End navigation and keep-visible selection when sorting. The visible process
table still has no scrollbar/thumb; its template is outside this unit's owned paths.

## Files changed

- `crates/flamewm-task-manager/src/app.rs` — add Home/End selection and retain the selected process
  in view after sorting when its PID/start-time still matches.
- `docs/fusion/v21-units/L07-task-manager.hub.md` — request the template/UI-hub work required to
  expose a real draggable scrollbar without editing a shared UI boundary.
- `docs/fusion/v21-units/L07-task-manager.md` — record route/source evidence, status, risks and
  future acceptance observations.
- `.agents/runtime/L07-task-manager-route.json` — local-only route ledger for the assigned work.

## Blockers

- A real scrollbar/thumb needs `ui/task-manager/task-manager.html` and `.css` plus the shared UI
  input contract for track/thumb dragging. Those paths and shared UI hubs are not owned by L07.
- No source-only evidence establishes runtime behavior or native UI event semantics beyond the
  current calls reviewed.

## Next worst problems found

- Add a real bounded scrollbar track/thumb and drag/track-click interaction through the shared UI
  hub; retain actual process-count extent and clamp after filtering, resizing, sorting, and process
  exit. Preserve the existing fixed header.
- Reassess work for unchanged PID/name sort and filter data to avoid rebuilding full result order on
  every sample, while preserving correct CPU/memory ordering and current visible cadence.
- Keep auditing selected PID/start-time against recycled PIDs before context-menu actions; existing
  worker-side identity rechecks remain authoritative.

## Future acceptance observations (not tests)

- With thousands of processes, Home/End selects the first/last matching process and scrolls it into
  view; Up/Down and PageUp/PageDown preserve identity and keep the selection visible.
- Sorting with a selected live PID/start-time keeps that row visible; a stale or filtered-out
  identity does not become an action target.
- A real scrollbar reflects total filtered rows and visible rows, supports wheel, track click and
  thumb drag, and clamps after query changes, resize, reorder, and process exit.
- Run native task-manager integration and compile checks only after the source-only restriction is
  lifted; none were run for this slice.
