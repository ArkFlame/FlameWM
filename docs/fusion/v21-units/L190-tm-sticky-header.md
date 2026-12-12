V21-DONE
# L190-tm-sticky-header

## Ownership
May edit crates/flamewm-task-manager/src/app.rs (Edit only; never delete) and ui/task-manager/task-manager.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Task Manager: sticky column header stays while rows scroll; sort indicator; verify header not part of virtual rows; cite file:line.

## Evidence

- Loaded routes/skills: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-reference-mining`, and `no-adhoc-scripts`; repository `.opencode/ROUTES.md`
  maps FlameWM source work to source-first and Rust changes to rust-systems.
- No Cargo/Python version command used; `scripts/version` invokes prohibited
  Python. Source metadata in the prior unit identifies workspace version 0.2.48.
- `ui/task-manager/task-manager.html:9` defines `.table-head` before the
  independent `#process-list` at line 11, which contains the fixed row slots.
  Therefore row scrolling cannot move the column header into or with the
  virtualized rows.
- `ui/task-manager/task-manager.css:43` fixes header height at 46px and sets
  `flex-shrink:0`; `:52` gives the separate row list `min-height:0` and clipped
  overflow, implementing a fixed header above the scrolling viewport without
  unsupported sticky positioning.
- `crates/flamewm-task-manager/src/app.rs:802-816` updates the four sortable
  header labels with `↑`/`↓` only on the active sort. Existing click routing
  at lines 1088-1091 invokes `choose_sort`; no Rust change was needed.
- No `.vendor` precedent used: local reference search returned no
  `TaskList.qml`; no reference revision or license applies.
- Source-only inspection/edit; nothing compiled or tested.

## Status

Landed: the assigned sticky-header and active sort-direction indicator behavior
already existed and is wired to the list/sort flow; added the explicit row
semantic to the existing header container.

### Files changed

- `ui/task-manager/task-manager.html` — marks the separate column header as a
  row for semantic identification.
- `docs/fusion/v21-units/L190-tm-sticky-header.md` — records evidence, status,
  limitations, and future acceptance observations.

### Blockers

- Renderer/runtime behavior is not verified; builds, tests, and app runs were
  explicitly prohibited.

### Next worst problems

- None established within this narrow task; do not infer runtime behavior from
  source inspection.

### Future acceptance observations

- Scroll the process list and confirm header remains visible at constrained
  window heights.
- Sort each sortable column in both directions and confirm the displayed glyph
  matches order while selection remains attached to process identity.
- Confirm observations on supported backends during an authorized runtime phase.

## Evidence
