V21-DONE
# L89r2-taskmgr-sticky-header

## Ownership
Sole writer: crates/flamewm-task-manager/src/app.rs and ui/task-manager/task-manager.{html,css}. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Task Manager column header must stay fixed while rows scroll (sticky header) and sorted column shows direction glyph; clicking a header toggles sort; selection by PID is preserved across re-sort.

## Evidence

- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`,
  and `no-adhoc-scripts`. Workspace version script was not run because it
  invokes prohibited Python; version `0.2.48`, edition 2024, and MSRV 1.89
  were read from source metadata.
- `ui/task-manager/task-manager.html` puts `.table-head` outside the sibling
  `#process-list`; the process rows are virtualized and clipped by that list.
  The header therefore stays in normal fixed layout while application scrolling
  advances rows, not via browser-style `position: sticky`.
- `ui/task-manager/task-manager.css` already defined a 46px header with no
  growth. It now also sets `flex-shrink:0`, retaining that header height under
  constrained vertical layout. This uses the renderer's existing flex sizing
  model; no unsupported sticky-position feature is introduced.
- `crates/flamewm-task-manager/src/app.rs` maps header clicks to `choose_sort`,
  toggles direction on repeated selection, emits `↑`/`↓` beside the active
  column label, and retains/reveals selected `(pid, starttime)` on sorting.
  No Rust change was needed for those existing behaviors.
- Reference-first search for local Plasma System Monitor/libksysguard source
  found no relevant source. No upstream precedent was used; no revision or
  license applies.
- Source review only. No compilation, tests, runtime, or renderer behavior was
  verified, as required by this source-only assignment.

## Status

Partial. The header's existing outside-viewport placement and the sorting/glyph
behavior already satisfy most of the mission. The explicit flex no-shrink rule
is landed; literal sticky positioning was not added because the renderer exposes
only flow/absolute positioning and the header is already outside row scrolling.

### Files changed

- `ui/task-manager/task-manager.css` — prevent the fixed header row from
  shrinking when the task-manager layout is vertically constrained.
- `docs/fusion/v21-units/L89r2-taskmgr-sticky-header.md` — record source
  evidence, route, outcome, constraints, and future acceptance observations.

### Blockers

- Runtime and renderer-layout behavior remain unverified; compilation and tests
  were explicitly forbidden.
- The custom renderer has no sticky positioning mode; the current sibling
  layout achieves the requested fixed-header behavior without it.

### Next worst source-confirmed problems

- None established within this narrowly assigned sticky-header/sort-glyph task.
  Do not infer large-process-count performance or runtime behavior from source.

### Future acceptance observations (not tests)

- Scroll the process list and confirm the header remains visible at its intended
  46px height, including a constrained window height.
- Sort repeatedly and confirm the direction glyph matches the ordering and the
  selected process remains visible by `(pid, starttime)`.
- Observe those behaviors with large process counts on supported backends in
  an explicitly authorized runtime-validation phase.

## PARENT NOTE
Do not touch `accept()` or `selected_position`. Implement only the HTML/CSS sticky header and sort-direction glyph wired through the existing header click action. Current source already keeps the header outside the scrolled rows and emits the active-direction glyph from the existing click action.
