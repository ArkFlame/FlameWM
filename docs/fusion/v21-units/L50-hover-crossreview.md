V21-DONE
# L50-hover-crossreview

## Ownership
flamewm-shell event_router hover + taskbar/status hover code (read-only first; edit only genuine gaps; L11/L04 landed earlier; re-read).

## Mission
Independent cross-review of the taskbar bottom-right hover path: trace pointer enter/motion/leave -> hovered target id -> state/projection -> paint -> damage, from CURRENT source. Prove or fix: same-target zero work, old+new padded damage, no timer dwell on ordinary hover (drag dwell 1000ms must stay), trailing latest state. Make the edit for each real gap you find.

## Handoff sections
8 (H01-H04, H08)

## Evidence

- Route evidence: workspace version is 0.2.48; read `AGENTS.md`, V21 handoff sections 3–12,
  `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`,
  `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and `.agents/PROTOCOL.md`. Loaded
  `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`,
  `flamewm-reference-mining`, and `no-adhoc-scripts`.
- Current source: `crates/flamewm-shell/src/event_router/route.rs` routes ordinary task/tray hover
  directly to return without projection or timer scheduling. When media is closed it clears
  `media_focus` on every such event, even when already `None`; now it writes only when focus is
  actually set. Existing drag-only activation remains in `event_router/file_drag_hover.rs` and
  `taskbar/drag_hover.rs`, with `HOVER_ACTIVATE_MS = 1000`.
- Scope limit: this owner does not contain hover-target geometry, retained paint, X11 damage/
  upload, or Wayland scene submission. Therefore old/new padded damage, transport locality and
  trailing-render scheduling could not be proven from this lane's source.
- Reference: `.vendor/plasma-desktop/applets/taskmanager/qml/MouseHandler.qml` (vendored local
  checkout; revision unavailable without prohibited git), GPL-2.0-or-later. It keeps hovered item
  identity and only restarts activation timing when the hovered item changes; its delay concerns
  drag/group activation and is not a general hover delay. No code copied.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-shell/src/event_router/route.rs` — avoid redundant focus-state writes on
    ordinary task/tray hover.
  - `docs/fusion/v21-units/L50-hover-crossreview.md` — record route/source/reference evidence,
    scope limits and future acceptance.
- Blockers: paint/damage/upload and output-scheduling owners are outside this unit; source-only
  policy forbids runtime proof. No build, test or run was performed.
- Next worst source-confirmed problems: inspect the owning renderer paths for retained hover damage
  restoration and transport locality; trace Wayland invalidation and trailing-latest render wake
  independently of the input-event route.
- Future acceptance observations (not tests): matched rapid hover passes on X11 and Wayland show
  stable semantic state on same target, correct old/new region restoration, no full-surface upload
  for local hover when retained state is valid, and the newest hover is painted after pointer stop;
  ordinary hover has no dwell while drag activation still waits one second.
