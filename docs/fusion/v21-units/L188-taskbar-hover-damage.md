V21-OPEN
# L188-taskbar-hover-damage

## Ownership
May edit crates/flamewm-shell/src/taskbar/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Taskbar hover: same-target hover must do zero work; on target change damage only old+new button rects padded; cite file:line, fix gaps.

## Evidence

- Loaded route skills: `flamewm-source-first`, `flamewm-rust-systems`, and
  `flamewm-reference-mining`; `no-adhoc-scripts` was also loaded for repository
  search/edit constraints. The relevant handoff contract is `docs/fusion/V21-HANDOFF.md`
  sections 8, 10, 11 and 12. `.vendor/**` has no available files, so no upstream
  precedent was used.
- Current taskbar-owned code does not contain ordinary pointer-hover handling:
  `crates/flamewm-shell/src/taskbar/drag_hover.rs:1-8,39-75` is specifically the
  deliberate 1000 ms drag-hover timer; retain it unchanged. `taskbar/status/mod.rs:28-40`
  contains a tray-only projection path, but does not own hover or damage.
- `crates/flamewm-shell/src/app/input.rs:1-12` only stores the output pointer;
  taskbar hover, semantic target, and damage ownership are not routed through the
  assigned `taskbar/**` tree. Panel template/style inputs are in `ui/shell/panel.html`
  and `ui/shell/flamewm.css`, outside this unit's ownership. `projection/panel.rs:203-216`
  concerns retained element backgrounds, not semantic hover transitions.
- Root cause remains unproven: the full input-to-render transport chain and actual
  repaint/upload/scene work cannot be verified from the assigned files alone. No safe,
  fully wired change can be made inside this ownership without inventing an orphan helper
  or changing parent-owned input/UI/renderer files. No production code changed.

## Status

Partial (blocked before implementation; leave `V21-OPEN`).

### Files changed

- `docs/fusion/v21-units/L188-taskbar-hover-damage.md` — recorded source findings,
  ownership blocker, and future acceptance observations.

### Blockers

- Ordinary taskbar hover and rendering are not implemented in `taskbar/**`; parent
  ownership is required to trace/modify the input/controller and UI/renderer damage path.
- `.vendor/**` is absent; no local reference precedent was available.

### Next worst problems found

- Within the inspected taskbar owner, no additional source-confirmed hover defect can be
  fixed without widening ownership. Continue by assigning the cross-owner hover chain
  (input, projection/template, renderer transport) and identify the measured source path
  before selecting a repair.

### Future acceptance observations (not tests)

- Repeated motion over one semantic button causes no state mutation, document/layout work,
  IPC, upload, or scene rebuild.
- Changing targets damages only the padded old/new button rectangles, clipped to panel
  bounds; stationary-pointer re-hit after geometry changes clears stale state.
- Rapid taskbar status-icon crossings remain responsive on X11 and Wayland with correct
  alpha/background restoration and no full-panel upload; retain normal visible cadence and
  the existing 1000 ms drag-hover activation.
