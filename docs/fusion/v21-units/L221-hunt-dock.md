V21-DONE
# L221-hunt-dock

## Ownership
May edit crates/flamewm-shell/src/app/dock.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in dock.rs (slot hit-test, reorder, trash drop, hover scale rect). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`,
  `lean-code`, and `no-adhoc-scripts`. Read the V21 handoff, architecture, contracts, routes,
  and assigned ownership. `scripts/version` was inspected but not run because its implementation
  invokes forbidden Python.
- Source reviewed: `crates/flamewm-shell/src/app/dock.rs` (complete), with active dock model and
  icon slot bounds in `crates/flamewm-shell/src/dock.rs`, `crates/flamewm-shell-core/src/dock.rs`,
  and `crates/flamewm-shell/src/async_projection/icon_binding.rs`.
- Vendor check: `.vendor/plasma-workspace` contained no dock matches; no vendor mechanism or
  provenance was used.
- Defect 1 (`dock.rs:460-462`): disabling the dock destroyed its main and reveal surfaces but
  dropped the still-mapped hover-label handle when resetting `DockStage`; input `dock.enabled`
  changing to false while a label was visible left an orphan popup. Destroy the label too.
- Defect 2 (`dock.rs:479-510`): missing panel or missing matching output returned without hiding
  already mapped dock/reveal/label surfaces; input removing the dock's panel/output left the old
  dock visible at stale geometry. Hide those surfaces and clear mapped/label-visible cache state.
- Defect 3 (`dock.rs:767-769`): a changed dock projection retained `dock_hover` by numeric slot;
  input changing/reordering entries while the pointer stayed still could show the old label or
  hover identity for the new occupant. Clear it on projection rebuild; the next hover event
  re-hit-tests current slots.

## Completion

- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-shell/src/app/dock.rs` — destroy stale label, hide dock surfaces when
    placement authority disappears, and clear stale hover identity after reprojection.
  - `docs/fusion/v21-units/L221-hunt-dock.md` — record source findings and completion.
- Blockers: no source-level blocker. Required runtime/build checks are prohibited by the brief.
- Next worst problems found: no additional issue could be confirmed within the reviewed dock
  paths without runtime evidence; specifically, trash drop and hover-scale edge behavior remain
  unproven.
- Future acceptance observations (not tests): disable while label visible leaves no popup;
  remove panel/output while mapped leaves no stale dock surface; reorder entries beneath a
  stationary pointer shows no stale label/scale; verify trash drop and hover-scale behavior on
  supported edges.
