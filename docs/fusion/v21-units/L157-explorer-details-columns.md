V21-OPEN
# L157-explorer-details-columns

## Ownership
May edit crates/flamewm-explorer/src/app/** column/resize code. Re-read before edit; never revert committed work; use Edit only.

## Mission
Explorer column resize drag: repaint only header and visible rows once per pointer batch; clamp widths; persist widths without per-motion disk writes.

## Evidence

- Route: all FlameWM work -> `flamewm-source-first`; Rust behavior -> `flamewm-rust-systems`; performance objective -> `flamewm-performance-proof`. Loaded all three.
- Contract read: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and this unit.
- Current call path (rechecked): `crates/flamewm-explorer/src/app/input.rs::event` routes `explorer.colgrip.*` to `column_grip`; `app/scroll.rs::column_grip` updates widths on each Motion and saves preferences on Release. The handler has no document access.
- Each Motion is marked as a state change by `app/input.rs::event`; `main.rs`'s UI action callback then reaches `app.project(document)`, whose normal path reprojects full chrome and rows. `app/projection.rs::project_rows` includes width values in `RowsKey`, so width changes require row geometry refresh. Header geometry is currently emitted in the complete `project` body.
- Width minimums and adjacent-column transfer are implemented by `crates/flamewm-explorer/src/columns.rs::Widths::drag_divider`; widths are persisted through `app/menus.rs::save_prefs` on release, not per motion. `main.rs` loads and clamps saved widths.
- Ownership blocker (verified against current source): `crates/flamewm-explorer/src/main.rs` calls `app.event(action)` at line 572 and falls through to `app.project(document)` at line 614; both are outside this unit's authorized paths. No partial helper can be fully wired from the owned paths. Exact parent change is recorded in the companion `.hub.md`.
- Reference-first check was not pursued: current source fully identifies the local behavior and the blocker; no upstream mechanism was needed to specify the required integration.

## Delivery

- Status: BLOCKED (no production code landed because the only complete integration point is outside the assigned ownership; parent authorization/integration is required).
- Files changed:
  - `docs/fusion/v21-units/L157-explorer-details-columns.md` — records source trace, ownership blocker, and future acceptance observations.
  - `docs/fusion/v21-units/L157-explorer-details-columns.hub.md` — exact parent-owned callback integration needed to complete the change.
- Blockers: parent must apply the callback change described in the hub note, then assign/authorize the required shared-path integration for a worker to implement the selective projection.
- Next worst source-confirmed problem: each column-drag Motion currently enters the normal full projection path; this is the mission root cause and remains unresolved.
- Future acceptance observations (not tests): while dragging, each pointer batch updates column header geometry and visible row column geometry only; widths stay at minimums; persistence occurs once at drag release; no resize motion writes the preferences file.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, and `flamewm-performance-proof` loaded; routing table confirms source-first for FlameWM, Rust systems for Rust ownership/events, and performance-proof for performance objectives.
- Checks: source inspection only, as required. No code was compiled or tested.
